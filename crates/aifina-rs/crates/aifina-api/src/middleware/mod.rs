//! Strictly ordered 9-Barrier Tower/Axum Pipeline (`S03.01 §1.1`, `P1.5 §3.3`):
//!
//! 1. `OtelTraceLayer` — W3C `traceparent` + `CorrelationId` (`cmd_...`)
//! 2. `DeadlineAndSizeLayer` — streaming `<= 4 MiB` cap (chunked-safe -> `413`) + `<= 25s` deadline (`504`)
//! 3. `AuthnContextLayer` — OAuth 2.1 Bearer, `X-Flex-Sibling-Token`, `X-Axioma-Wire-Signature`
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

pub mod fenced_write_retry;
pub mod pdp_and_rls_prologue;
pub mod persona_and_entitlement;
pub mod placement_and_rate_limit;

pub use fenced_write_retry::{
    FencedRetryableHint, FencedWriteRetryLayer, PreservedFencedClaim, RawCasChunkBytes,
};
pub use pdp_and_rls_prologue::RlsPrologue8Guc;

use aifina_core::{ActorKind, CommandReceiptId, ProblemDetails, TenantCtx};
use aifina_ports::{EntitlementMode, HumanActorProof};
use aifina_store_pg::{IdempotentClaimOutcome, PgStoreError, with_pg_custody_context};
use axum::body::{Body, Bytes};
use axum::extract::{FromRequestParts, MatchedPath, Path, Request, State};
use axum::http::header::{ACCEPT_RANGES, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, RANGE};
use axum::http::{HeaderValue, Method, Response, StatusCode};
use axum::middleware::Next;
use http_body_util::BodyExt;
use serde_json::Value;

use crate::idempotency::{
    DEFAULT_LEASE_TTL_SECONDS, IN_PROGRESS_RETRY_AFTER_SECONDS, ReplayProbeResult,
    RequestTupleFingerprint, StoredReceiptOutcome, canonicalize_query_map,
    compute_request_fingerprint, parse_single_byte_range, validate_idempotency_key,
};
use crate::router::ApiState;
use crate::wire::{
    JSON_CONTENT_TYPE, check_boundary_free_json, check_boundary_free_query,
    is_boundary_exempt_route, jcs_problem_response, jcs_problem_response_with_headers,
    next_correlation_id, parse_json_body_strict, verify_axioma_wire_signature,
    verify_flex_sibling_token,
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

fn is_public_route(path: &str) -> bool {
    path == "/healthz"
        || path == "/readyz"
        || path == "/ws/v1/intents"
        || path == "/api/v1/openapi.json"
}

fn is_mutating_idempotent_route(method: &Method, path: &str) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) && path != "/mcp/v1"
        && path != "/api/v1/personas/ws-ticket"
        && path != "/api/v1/reports/fls-ledger"
        && !path.starts_with("/api/v1/cas/uploads")
        && path != "/api/v1/sync/push"
        && path != "/api/v1/authority/claim-dr-writer"
        && path != "/api/v1/partner/assertions/issue"
        && path != "/api/v1/partner/whitelabel/theme"
        && !(path.starts_with("/api/v1/partner/staff/") && path.ends_with("/revoke-instant"))
        && !(path.starts_with("/api/v1/partner/clients/") && path.ends_with("/handover"))
}

fn is_export_route(path: &str) -> bool {
    path.starts_with("/api/v1/reports/export/")
}

fn route_ability_for_human_proof(path: &str) -> Option<&'static str> {
    if path.ends_with("/push-draft") || path.ends_with("/push-unsigned") {
        Some("bank.draft.push_unsigned")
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
        && (path.ends_with("/push-draft")
            || path.ends_with("/push-unsigned")
            || path.ends_with("/batch-sign")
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
        let frame = frame_res.map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("error reading HTTP request body stream: {e}"),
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
    let traceparent = req
        .headers()
        .get("traceparent")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .map_or_else(
            || {
                format!(
                    "00-{:032x}-00f067aa0ba902b7-01",
                    correlation_id.as_str().len()
                )
            },
            str::to_owned,
        );

    let deadline = Duration::from_millis(state.config.request_deadline_ms);
    let fut = execute_barriers_2_to_9(
        Arc::clone(&state),
        req,
        next,
        correlation_id.clone(),
        traceparent.clone(),
    );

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
    resp
}

async fn execute_barriers_2_to_9(
    state: Arc<ApiState>,
    req: Request,
    next: Next,
    correlation_id: CommandReceiptId,
    traceparent: String,
) -> Response<Body> {
    let request_start = std::time::Instant::now();
    let method = req.method().clone();
    let path = req.uri().path().to_owned();
    let raw_query = req.uri().query().map(str::to_owned);
    let route_template = req
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| path.clone(), |mp| mp.as_str().to_owned());

    // Public endpoints (`/healthz`, `/readyz`, `/ws/v1/intents`) bypass auth/idempotency barriers.
    if is_public_route(&path) {
        return next.run(req).await;
    }

    // Method check for `/mcp/v1` (GET/DELETE -> 405 Method Not Allowed with Allow: POST).
    if path == "/mcp/v1" && method != Method::POST {
        return crate::mcp::mcp_method_not_allowed_response(method.as_str());
    }

    let (mut parts, body) = req.into_parts();
    let preserved_fenced_claim = parts
        .extensions
        .remove::<PreservedFencedClaim>()
        .map(|p| p.0);

    // --- BARRIER 2: DeadlineAndSizeLayer (strict streaming <= 4 MiB, chunked-safe) ---
    let body_bytes = match read_body_bounded_streaming(body, state.config.max_body_bytes).await {
        Ok(b) => b,
        Err(prob) => {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    };

    let now_secs = current_epoch_secs(&state);

    // --- BARRIER 3 & 4: AuthnContextLayer + PersonaContextLayer ---
    let (tenant_ctx, partner_context) = match authenticate_and_verify_persona(
        &state,
        &parts.headers,
        &path,
        &body_bytes,
        correlation_id.clone(),
        now_secs,
    )
    .await
    {
        Ok(res) => res,
        Err(prob) => {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    };

    // --- BARRIER 5: PdpAndRlsPrologueLayer ---
    // 5a. Lexical JSON scan (exempt binary CAS chunk PATCH uploads).
    let is_cas_binary_patch = method == Method::PATCH && path.starts_with("/api/v1/cas/uploads/");
    let mut parsed_body = if is_cas_binary_patch {
        Value::Null
    } else {
        match parse_json_body_strict(&body_bytes) {
            Ok(v) => v,
            Err(prob) => {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string()),
                );
            }
        }
    };

    // 5b. Recursive Boundary-Free Payload Law (body + query).
    if !is_boundary_exempt_route(method.as_str(), &path) {
        if let Err(prob) = check_boundary_free_query(raw_query.as_deref()) {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
        if let Err(prob) = check_boundary_free_json(&parsed_body, "") {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    }

    // Completed receipts can be returned by Barrier 6 without re-entering the command bus.
    if method == Method::POST && route_template == "/api/v1/metadata/commands/{key}" {
        let key = match Path::<String>::from_request_parts(&mut parts, &state).await {
            Ok(Path(key)) => key,
            Err(e) => {
                return jcs_problem_response(
                    &ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
                        .with_status(400),
                );
            }
        };
        if let Err(problem) =
            aifina_config_payroll::adapters::authorize_server_egress(&tenant_ctx, &key)
        {
            return jcs_problem_response(
                &problem
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    }

    // 5c. ai_forbidden barrier: ONLY interactive `ActorKind::Human` (not AI-delegated) with a
    //     fresh, bound `HumanActorProof` (`<= 300s`) may invoke external legal/banking actions.
    //     Also extract optional proof headers/fields when provided on SoD / Break-Glass routes.
    let extracted_proof_token = parts
        .headers
        .get("X-Human-Actor-Proof")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            parsed_body
                .get("humanProofToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .map(str::to_owned);

    if let Some(fields) = parsed_body.as_object_mut() {
        fields.remove("humanProofToken");
    }

    let human_actor_proof = if is_ai_forbidden_route(&method, &path) {
        let delegated_by_ai = state
            .authz
            .with_lock(|st| {
                Ok(st
                    .ai_delegated_sessions
                    .contains(tenant_ctx.session_id.as_str()))
            })
            .unwrap_or(false);
        if tenant_ctx.actor_kind != ActorKind::Human || delegated_by_ai {
            let prob = ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!(
                    "route `{method} {path}` has ai_forbidden=true; actor_kind `{:?}` (delegated_by_ai={delegated_by_ai}) is forbidden, interactive HumanActorProof required",
                    tenant_ctx.actor_kind
                ),
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return jcs_problem_response(&prob);
        }
        let Some(ref token) = extracted_proof_token else {
            let prob = ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                format!(
                    "route `{method} {path}` requires a fresh HumanActorProof (X-Human-Actor-Proof or humanProofToken)"
                ),
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return jcs_problem_response(&prob);
        };
        let Some(proof) = state.lookup_human_actor_proof(token) else {
            let prob = ProblemDetails::from_code(
                "aifina.auth.ai_execution_forbidden",
                "HumanActorProof token is unknown or unverified",
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return jcs_problem_response(&prob);
        };
        let trusted_ev = state
            .authz
            .with_lock(|st| Ok(st.trusted_mfa.get(token.as_str()).cloned()))
            .ok()
            .flatten();
        let binding = route_ability_for_human_proof(&path).map(|ability_key| {
            aifina_authz::OperationProofBinding {
                ability_key: ability_key.to_owned(),
                amount_minor: parsed_body
                    .get("amount")
                    .and_then(|a| a.get("minor"))
                    .and_then(Value::as_str)
                    .and_then(|s| s.parse::<i64>().ok()),
                account: parsed_body
                    .get("bankAccount")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            }
        });
        if let Err(prob) = aifina_authz::HumanActorProofVerifier::verify(
            Some(&proof),
            trusted_ev.as_ref(),
            &tenant_ctx.actor_id,
            &tenant_ctx.session_id,
            binding.as_ref(),
            now_secs,
        ) {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
        Some(proof)
    } else if let Some(ref token) = extracted_proof_token {
        state.lookup_human_actor_proof(token)
    } else {
        None
    };

    // 5d. Art. 86 NK RF Tax Hygiene Barrier (`SOD-08` cross-INN ban + `ClientDirectEgressPolicy` +
    //     live Control Plane `L0` MChD 003 gateway enforcement) strictly inside Barrier 5.
    if let Err(prob) = pdp_and_rls_prologue::enforce_tax_hygiene_art86_barrier(
        &state,
        &method,
        &path,
        &tenant_ctx,
        &parsed_body,
    )
    .await
    {
        return jcs_problem_response(
            &prob
                .with_instance(path)
                .with_correlation_id(correlation_id.to_string()),
        );
    }

    // 5e. PlacementRouter + PerOrgTokenBucket Admission (resolves authoritative placement_epoch,
    //     rejects override headers fail-closed, and bounds Shared-Pod DB concurrency <= 4 across
    //     Barriers 6, 8, and 9).
    let (_shared_pod_permit, resolved_pod_id, placement_epoch) =
        match placement_and_rate_limit::admit_placement_since(
            &state,
            &parts.headers,
            tenant_ctx.org_id.as_str(),
            request_start,
        )
        .await
        {
            Ok(res) => res,
            Err((prob, retry_after)) => {
                let is_fenced = prob.code == "aifina.sys.placement_fenced";
                let mut resp = jcs_problem_response_with_headers(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string()),
                    retry_after,
                    None,
                );
                if is_fenced {
                    resp.extensions_mut().insert(FencedRetryableHint {
                        org_id: tenant_ctx.org_id.to_string(),
                        tenant_ctx: Some(tenant_ctx),
                        preserved_claim: preserved_fenced_claim,
                        held_shared_pod_permit: false,
                    });
                }
                return resp;
            }
        };
    let held_shared_pod_permit = _shared_pod_permit.is_some();

    if !matches!(method, Method::GET | Method::HEAD) && path != "/api/v1/authority/claim-dr-writer"
    {
        if state
            .is_org_authority_fenced(tenant_ctx.org_id.as_str())
            .await
        {
            let prob = ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                format!(
                    "organization `{}` is fenced for reconciliation; invoke ClaimDisasterRecoveryWriterCommand",
                    tenant_ctx.org_id
                ),
            )
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return jcs_problem_response(&prob);
        }
        // Blocker 5 defense-in-depth: never admit mutations on an unchecked (org, pod, epoch)
        // when authority enforcement is active (even if local DB claims CLEAN after an unchecked restore!).
        if state.is_authority_enforcement_enabled()
            && !state.is_org_boot_verified(
                tenant_ctx.org_id.as_str(),
                &resolved_pod_id,
                placement_epoch,
            )
        {
            let now_ms = current_epoch_secs(&state).saturating_mul(1000);
            if let Err(prob) = state
                .verify_authority_boot_admission(&tenant_ctx, placement_epoch, None, now_ms)
                .await
            {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string()),
                );
            }
        }
    }

    // 5f. Build and validate all 8 canonical `axioma.*` GUCs from verified authz + placement context,
    //     then scope `axioma.sandbox` around ALL subsequent DB barriers (Barriers 6, 7, 8, AND 9)
    //     so verified sandbox sessions can NEVER probe or claim production receipts!
    let sandbox_mode = state.is_session_sandbox(&tenant_ctx.session_id);
    let rls_prologue = match pdp_and_rls_prologue::build_validated_8guc_prologue(
        &tenant_ctx,
        sandbox_mode,
        placement_epoch,
    ) {
        Ok(p) => p,
        Err(prob) => {
            return jcs_problem_response(
                &prob
                    .with_instance(path)
                    .with_correlation_id(correlation_id.to_string()),
            );
        }
    };

    let sandbox_for_pipeline = rls_prologue.sandbox;
    aifina_store_pg::with_pg_sandbox_mode(sandbox_for_pipeline, async move {
        // --- BARRIER 6: IdempotencyReplayProbeLayer (STRICTLY BEFORE Barrier 7!) ---
        let mutating = is_mutating_idempotent_route(&method, &path);
        let mut idemp_tuple_info: Option<(String, String, String)> = None;
        let mut matching_preserved_claim: Option<ActiveIdempotencyClaim> = None;

        if mutating {
            let raw_key = parts
                .headers
                .get("Idempotency-Key")
                .and_then(|v| v.to_str().ok());
            let idemp_key = match validate_idempotency_key(raw_key) {
                Ok(k) => k.to_owned(),
                Err(prob) => {
                    return jcs_problem_response(
                        &prob
                            .with_instance(path)
                            .with_correlation_id(correlation_id.to_string()),
                    );
                }
            };

            let command_key = format!("{} {}", method.as_str(), route_template);
            let route_params = extract_route_params(&route_template, &path);
            let query_map = canonicalize_query_map(raw_query.as_deref());
            let tuple = RequestTupleFingerprint {
                b: &parsed_body,
                m: method.as_str(),
                o: tenant_ctx.org_id.as_str(),
                p: &route_template,
                q: query_map,
                r: route_params,
            };
            let fingerprint = match compute_request_fingerprint(&tuple) {
                Ok(fp) => fp,
                Err(prob) => {
                    return jcs_problem_response(
                        &prob
                            .with_instance(path)
                            .with_correlation_id(correlation_id.to_string()),
                    );
                }
            };

            if let Some(router) = &state.placement_router {
                match router
                    .probe_idempotency_receipt(&tenant_ctx, &idemp_key, &fingerprint)
                    .await
                {
                    Err(PgStoreError::IdempotencyPayloadMismatch) => {
                        let prob = ProblemDetails::from_code(
                            "aifina.idempotency.fingerprint_mismatch",
                            "Idempotency-Key reused with different {b,m,o,p,q,r} request tuple",
                        )
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string());
                        return jcs_problem_response(&prob);
                    }
                    Ok(Some(rec)) if rec.status == "COMPLETED" => {
                        let status_u16 = u16::try_from(rec.status_code.unwrap_or(200)).unwrap_or(200);
                        let stored_str = rec.result_json.unwrap_or_else(|| "{}".to_owned());
                        let outcome = parse_pg_stored_receipt_outcome(status_u16, stored_str);
                        return build_replayed_response(
                            &state,
                            &tenant_ctx,
                            held_shared_pod_permit,
                            &parts.headers,
                            outcome,
                            rec.commit_wal_lsn.as_deref(),
                        )
                        .await;
                    }
                    Ok(Some(rec)) => {
                        if let Some(ref prev) = preserved_fenced_claim
                            && rec.status == "IN_PROGRESS"
                            && rec.lease_token.as_deref() == Some(prev.lease_token.as_str())
                        {
                            matching_preserved_claim = Some(prev.clone());
                        }
                        idemp_tuple_info = Some((command_key, idemp_key, fingerprint));
                    }
                    Ok(None) => {
                        idemp_tuple_info = Some((command_key, idemp_key, fingerprint));
                    }
                    Err(err) => {
                        let is_fenced = matches!(err, PgStoreError::PlacementFenced(_));
                        let prob = err
                            .to_problem_details()
                            .with_instance(path)
                            .with_correlation_id(correlation_id.to_string());
                        let mut resp = jcs_problem_response(&prob);
                        if is_fenced {
                            resp.extensions_mut().insert(FencedRetryableHint {
                                org_id: tenant_ctx.org_id.to_string(),
                                tenant_ctx: Some(tenant_ctx),
                                preserved_claim: preserved_fenced_claim,
                                held_shared_pod_permit,
                            });
                        }
                        return resp;
                    }
                }
            } else {
                match state.idempotency.probe_replay(
                    tenant_ctx.org_id.as_str(),
                    &command_key,
                    &idemp_key,
                    &fingerprint,
                ) {
                    Ok(ReplayProbeResult::FingerprintMismatch) => {
                        let prob = ProblemDetails::from_code(
                            "aifina.idempotency.fingerprint_mismatch",
                            "Idempotency-Key reused with different {b,m,o,p,q,r} request tuple",
                        )
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string());
                        return jcs_problem_response(&prob);
                    }
                    Ok(ReplayProbeResult::CompletedReplay {
                        cmd_receipt_id: _,
                        outcome,
                    }) => {
                        // Immediate verbatim replay BEFORE Barrier 7 KillSwitch/LicenseGate!
                        return build_replayed_response(
                            &state,
                            &tenant_ctx,
                            held_shared_pod_permit,
                            &parts.headers,
                            outcome,
                            None,
                        )
                        .await;
                    }
                    Ok(ReplayProbeResult::MissOrInProgress) => {
                        idemp_tuple_info = Some((command_key, idemp_key, fingerprint));
                    }
                    Err(prob) => {
                        return jcs_problem_response(
                            &prob
                                .with_instance(path)
                                .with_correlation_id(correlation_id.to_string()),
                        );
                    }
                }
            }
        }

        // --- BARRIER 7: KillSwitchAndLicenseGateLayer ---
        let ks = state.kill_switch.load();
        if ks.engaged && mutating && !is_export_route(&path) {
            let prob = ProblemDetails::from_code(
                "aifina.plugin.incompatible_or_parked",
                format!("Kill-Switch engaged: {}", ks.reason),
            )
            .with_retryable(ks.retryable)
            .with_instance(path)
            .with_correlation_id(correlation_id.to_string());
            return jcs_problem_response(&prob);
        }

        if let Some(ref lic_store) = state.entitlement_store {
            if let Err(prob) = lic_store
                .enforce_http_admission(&tenant_ctx, method.as_str(), &path, &parsed_body)
                .await
            {
                return jcs_problem_response(
                    &prob
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string()),
                );
            }
        } else {
            let license_mode = state.entitlement_mode_for(&tenant_ctx.org_id);
            if mutating && !is_export_route(&path) {
                match license_mode {
                    EntitlementMode::Active | EntitlementMode::GraceFull => {}
                    EntitlementMode::LegacyStatutoryCompletion
                    | EntitlementMode::ExpiredReadExportOnly
                    | EntitlementMode::ReadOnlyDeterministic => {
                        let prob = ProblemDetails::from_code(
                            "aifina.license.read_only_grace_expired",
                            format!(
                                "organization `{}` license state is {:?}; new mutations blocked while GET & exports remain 200 OK",
                                tenant_ctx.org_id, license_mode
                            ),
                        )
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string());
                        return jcs_problem_response(&prob);
                    }
                }
            }
        }

        // --- BARRIER 8: IdempotencyClaimLayer (TX1 claim / expired lease takeover) ---
        let idempotency_claim = if let Some(prev_claim) = matching_preserved_claim {
            Some(prev_claim)
        } else if let Some((command_key, idemp_key, fingerprint)) = idemp_tuple_info {
            let lease_ttl = state
                .config
                .lease_ttl_secs
                .unwrap_or(DEFAULT_LEASE_TTL_SECONDS);
            if let Some(router) = &state.placement_router {
                match router
                    .claim_idempotency_lease_tx1(
                        &tenant_ctx,
                        &state.admission_control,
                        held_shared_pod_permit,
                        &command_key,
                        &idemp_key,
                        &fingerprint,
                        now_secs,
                        lease_ttl,
                    )
                    .await
                {
                    Ok(
                        IdempotentClaimOutcome::ClaimedFresh {
                            cmd_receipt_id,
                            lease_token,
                        }
                        | IdempotentClaimOutcome::StolenExpired {
                            cmd_receipt_id,
                            lease_token,
                        },
                    ) => {
                        let parsed_id = CommandReceiptId::parse(&cmd_receipt_id)
                            .unwrap_or_else(|_| CommandReceiptId::generate());
                        Some(ActiveIdempotencyClaim {
                            command_key,
                            idempotency_key: idemp_key,
                            cmd_receipt_id: parsed_id,
                            lease_token,
                        })
                    }
                    Ok(IdempotentClaimOutcome::AlreadyCompleted {
                        cmd_receipt_id: _,
                        status_code,
                        cached_response_jcs,
                        commit_wal_lsn,
                    }) => {
                        let status_u16 = u16::try_from(status_code).unwrap_or(200);
                        let outcome = parse_pg_stored_receipt_outcome(status_u16, cached_response_jcs);
                        return build_replayed_response(
                            &state,
                            &tenant_ctx,
                            held_shared_pod_permit,
                            &parts.headers,
                            outcome,
                            commit_wal_lsn.as_deref(),
                        )
                        .await;
                    }
                    Ok(IdempotentClaimOutcome::AlreadyInProgress) => {
                        let prob = ProblemDetails::from_code(
                            "aifina.idempotency.command_in_progress",
                            "concurrent request with identical Idempotency-Key is in progress",
                        )
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string());
                        return jcs_problem_response_with_headers(
                            &prob,
                            Some(IN_PROGRESS_RETRY_AFTER_SECONDS),
                            None,
                        );
                    }
                    Err(PgStoreError::IdempotencyPayloadMismatch) => {
                        let prob = ProblemDetails::from_code(
                            "aifina.idempotency.fingerprint_mismatch",
                            "Idempotency-Key reused with different {b,m,o,p,q,r} request tuple",
                        )
                        .with_instance(path)
                        .with_correlation_id(correlation_id.to_string());
                        return jcs_problem_response(&prob);
                    }
                    Err(PgStoreError::OrgRateLimited) => {
                        let prob = PgStoreError::OrgRateLimited
                            .to_problem_details()
                            .with_instance(path)
                            .with_correlation_id(correlation_id.to_string());
                        return jcs_problem_response_with_headers(&prob, Some(1), None);
                    }
                    Err(err) => {
                        let is_fenced = matches!(err, PgStoreError::PlacementFenced(_));
                        let prob = err
                            .to_problem_details()
                            .with_instance(path)
                            .with_correlation_id(correlation_id.to_string());
                        let mut resp = jcs_problem_response(&prob);
                        if is_fenced {
                            resp.extensions_mut().insert(FencedRetryableHint {
                                org_id: tenant_ctx.org_id.to_string(),
                                tenant_ctx: Some(tenant_ctx),
                                preserved_claim: preserved_fenced_claim,
                                held_shared_pod_permit,
                            });
                        }
                        return resp;
                    }
                }
            } else {
                match state.idempotency.claim_lease(
                    tenant_ctx.org_id.as_str(),
                    &command_key,
                    &idemp_key,
                    &fingerprint,
                    now_secs,
                    lease_ttl,
                ) {
                    Ok(claimed) => Some(ActiveIdempotencyClaim {
                        command_key,
                        idempotency_key: idemp_key,
                        cmd_receipt_id: claimed.cmd_receipt_id,
                        lease_token: claimed.lease_token,
                    }),
                    Err(prob) => {
                        let retry_after = if prob.status == 409 {
                            Some(IN_PROGRESS_RETRY_AFTER_SECONDS)
                        } else {
                            None
                        };
                        return jcs_problem_response_with_headers(
                            &prob
                                .with_instance(path)
                                .with_correlation_id(correlation_id.to_string()),
                            retry_after,
                            None,
                        );
                    }
                }
            }
        } else {
            None
        };

        let partner_binding = parts
            .headers
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|h| h.strip_prefix("Bearer "))
            .and_then(|tok| state.lookup_partner_session_binding(tok));

        let valid_until_ms = partner_context
            .as_ref()
            .and_then(|p| p.assertion_expires_at_secs)
            .map(|s| s.saturating_mul(1000));
        let mut rebuilt = Request::from_parts(parts, Body::from(body_bytes.clone()));
        if is_cas_binary_patch {
            rebuilt
                .extensions_mut()
                .insert(RawCasChunkBytes(body_bytes));
        }
        rebuilt.extensions_mut().insert(PipelineRequestContext {
            tenant_ctx,
            rls_prologue,
            parsed_body,
            traceparent,
            idempotency_claim,
            human_actor_proof,
            held_shared_pod_permit,
            partner_binding,
            partner_context: partner_context.clone(),
        });
        crate::partner_runtime::with_active_partner_ctx(partner_context, async move {
            if valid_until_ms.is_some() {
                aifina_store_pg::with_authz_valid_until_ms(valid_until_ms, next.run(rebuilt)).await
            } else {
                next.run(rebuilt).await
            }
        })
        .await
    })
    .await
}

fn authenticate_sibling_token(
    state: &ApiState,
    headers: &axum::http::HeaderMap,
    correlation_id: CommandReceiptId,
    now_secs: i64,
) -> Result<TenantCtx, ProblemDetails> {
    let sibling_hv = headers.get("X-Flex-Sibling-Token").ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "missing mandatory X-Flex-Sibling-Token header for FlexCRM seam",
        )
    })?;
    let token = sibling_hv.to_str().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid UTF-8 in X-Flex-Sibling-Token",
        )
    })?;
    let verified = verify_flex_sibling_token(
        token,
        &state.sibling_verifying_keys,
        &state.jti_replay_store,
        |org_id| state.current_policy_epoch(org_id),
        now_secs,
    )?;
    Ok(TenantCtx {
        tenant_id: verified.tenant_id,
        org_id: verified.org_id,
        actor_id: verified.actor_id,
        actor_kind: verified.actor_kind,
        session_id: aifina_core::SessionId::generate(),
        active_role_id: verified.claims.active_role_id,
        policy_epoch: verified.claims.aifina_policy_epoch,
        staff_epoch: 1,
        correlation_id,
        visible_direction_ids: String::new(),
        read_sensitive: false,
    })
}

async fn authenticate_and_verify_persona(
    state: &ApiState,
    headers: &axum::http::HeaderMap,
    path: &str,
    raw_body: &[u8],
    correlation_id: CommandReceiptId,
    now_secs: i64,
) -> Result<
    (
        TenantCtx,
        Option<crate::partner_runtime::ActivePartnerContext>,
    ),
    ProblemDetails,
> {
    // Path A: Ecosystem seams enforce their MANDATORY cryptographic scheme (ZERO fallback to Bearer!).
    if path.starts_with("/api/v1/seams/") {
        if path.starts_with("/api/v1/seams/flexcrm/") {
            let ctx = authenticate_sibling_token(state, headers, correlation_id, now_secs)?;
            return Ok((ctx, None));
        }
        // FinBridge and all other wire seams strictly require `X-Axioma-Wire-Signature` over JCS!
        let kid = verify_axioma_wire_signature(headers, raw_body, &state.wire_verifying_keys)?;
        let org_id = state.default_org_id.clone();
        return Ok((
            TenantCtx {
                tenant_id: state.default_tenant_id.clone(),
                org_id,
                actor_id: aifina_core::ActorId::from_parts(1_700_000_000_000, 0, 99),
                actor_kind: ActorKind::Service,
                session_id: aifina_core::SessionId::from_parts(1_700_000_000_000, 0, 99),
                active_role_id: format!("wire_seam:{kid}"),
                policy_epoch: state.current_policy_epoch(&state.default_org_id),
                staff_epoch: 1,
                correlation_id,
                visible_direction_ids: String::new(),
                read_sensitive: false,
            },
            None,
        ));
    }

    // Path B: Federated `X-Flex-Sibling-Token` Ed25519 JWS (`<= 45s`, `±5s`, JTI replay 60s, per-org `aifina_policy_epoch`).
    if headers.contains_key("X-Flex-Sibling-Token") {
        let ctx = authenticate_sibling_token(state, headers, correlation_id, now_secs)?;
        return Ok((ctx, None));
    }

    // Path C: OAuth 2.1 Bearer session token.
    let auth_header = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "missing Authorization Bearer, X-Flex-Sibling-Token, or X-Axioma-Wire-Signature",
            )
        })?;
    let token = auth_header.strip_prefix("Bearer ").ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "Authorization header must use Bearer scheme",
        )
    })?;
    let session = state.lookup_bearer_session(token).ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "Bearer token is unknown or expired",
        )
    })?;

    // Barrier 4: PersonaContext (`|active_persona| == 1`, live grant check, policy_epoch, staff_epoch).
    let resolved_persona =
        persona_and_entitlement::resolve_persona_and_sensitivity(state, &session, now_secs)?;
    let active_policy_epoch = state.current_policy_epoch(&session.org_id);
    if session.policy_epoch != active_policy_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            format!(
                "session policy_epoch {} != active {}",
                session.policy_epoch, active_policy_epoch
            ),
        ));
    }
    let active_staff_epoch = state.current_staff_epoch(&session.actor_id);
    if session.staff_epoch < active_staff_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.partner_staff_revoked",
            format!(
                "session staff_epoch {} < active {}",
                session.staff_epoch, active_staff_epoch
            ),
        ));
    }

    // Live Control Plane partner epoch check (`staff_epoch`, `assignment_epoch`, `engagement_epoch`)
    // + ConveyorRole lane isolation + transitive CP delegations (`M11`, `P2.7`).
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0i64, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let mut effective_read_sensitive = resolved_persona.read_sensitive;
    let mut active_partner_ctx: Option<crate::partner_runtime::ActivePartnerContext> = None;

    if let Some(assertion_hdr) = headers
        .get("X-Partner-Assertion")
        .and_then(|h| h.to_str().ok())
    {
        let signed: aifina_partners::assertion::SignedPartnerAssertion =
            serde_json::from_str(assertion_hdr).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.auth.unauthenticated",
                    format!("malformed X-Partner-Assertion JSON: {e}"),
                )
            })?;
        let verifier = state.partner_assertion_verifier.read().await;
        let payload = verifier
            .verify(&signed, now_secs)
            .map_err(|e| e.to_problem_details())?;
        if payload.target_org_id != session.org_id.as_str()
            || payload.staff_identity_id != session.actor_id.as_str()
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.partner_staff_revoked",
                "partner assertion target_org_id or staff_identity_id mismatch",
            ));
        }
        let Some(ref epoch_repo) = state.partner_epoch_repo else {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "partner epoch repository unavailable",
            )
            .with_status(503));
        };
        let cache_verdict = state.partner_epoch_cache.check_cached_fresh(
            &payload.partner_firm_id,
            &payload.staff_identity_id,
            &payload.target_org_id,
            payload.staff_epoch,
            payload.assignment_epoch,
            payload.engagement_epoch,
            Some(payload.lane_role),
            now_ms,
        );
        match cache_verdict {
            Some(Err(e)) => return Err(e.to_problem_details()),
            Some(Ok(())) => {}
            None => {
                use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
                let live = epoch_repo
                    .get_live_epochs(
                        &payload.partner_firm_id,
                        &payload.staff_identity_id,
                        &payload.target_org_id,
                    )
                    .await
                    .map_err(|e| e.to_problem_details())?
                    .ok_or_else(|| {
                        aifina_partners::PartnerError::Revoked(
                            "no active partner firm/staff/grant/pool binding".to_owned(),
                        )
                        .to_problem_details()
                    })?;
                live.validate_against(
                    payload.staff_epoch,
                    payload.assignment_epoch,
                    payload.engagement_epoch,
                    Some(payload.lane_role),
                )
                .map_err(|e| e.to_problem_details())?;
                state
                    .partner_epoch_cache
                    .record_live_observation(&live, now_ms);
            }
        }
        effective_read_sensitive =
            effective_read_sensitive && payload.lane_role.can_read_sensitive_payroll();
        active_partner_ctx = Some(crate::partner_runtime::ActivePartnerContext {
            partner_firm_id: payload.partner_firm_id.clone(),
            staff_id: Some(payload.staff_id.clone()),
            staff_identity_id: payload.staff_identity_id.clone(),
            org_id: payload.target_org_id.clone(),
            staff_epoch: payload.staff_epoch,
            assignment_epoch: payload.assignment_epoch,
            engagement_epoch: payload.engagement_epoch,
            lane_role: Some(payload.lane_role),
            assertion_expires_at_secs: Some(payload.expires_at),
        });
    } else if let Some(binding) = state.lookup_partner_session_binding(token) {
        if state.partner_epoch_repo.is_none() && state.placement_router.is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "fail-closed: partner Control Plane verification backend unavailable",
            )
            .with_status(503));
        }
        let sess_staff_i64 = i64::try_from(session.staff_epoch).unwrap_or(i64::MAX);
        let mut resolved_lane = binding.lane_role;
        match state.partner_epoch_cache.check_cached_fresh(
            &binding.partner_firm_id,
            session.actor_id.as_str(),
            session.org_id.as_str(),
            sess_staff_i64,
            binding.assignment_epoch,
            binding.engagement_epoch,
            binding.lane_role,
            now_ms,
        ) {
            Some(Err(e)) => return Err(e.to_problem_details()),
            Some(Ok(())) => {}
            None => {
                if let Some(ref epoch_repo) = state.partner_epoch_repo {
                    use aifina_partners::staff_epoch_revoker::PartnerEpochRepository as _;
                    let live = epoch_repo
                        .get_live_epochs(
                            &binding.partner_firm_id,
                            session.actor_id.as_str(),
                            session.org_id.as_str(),
                        )
                        .await
                        .map_err(|e| e.to_problem_details())?
                        .ok_or_else(|| {
                            aifina_partners::PartnerError::Revoked(
                                "no active partner firm/staff/grant/pool binding".to_owned(),
                            )
                            .to_problem_details()
                        })?;
                    live.validate_against(
                        sess_staff_i64,
                        binding.assignment_epoch,
                        binding.engagement_epoch,
                        binding.lane_role,
                    )
                    .map_err(|e| e.to_problem_details())?;
                    resolved_lane = resolved_lane.or(live.active_lane_role);
                    state
                        .partner_epoch_cache
                        .record_live_observation(&live, now_ms);
                } else if let Some(ref router) = state.placement_router {
                    router
                        .validate_partner_session_epochs(
                            &binding.partner_firm_id,
                            session.actor_id.as_str(),
                            session.org_id.as_str(),
                            sess_staff_i64,
                            binding.assignment_epoch,
                            binding.engagement_epoch,
                            binding
                                .lane_role
                                .map(aifina_partners::conveyor::ConveyorRole::as_str),
                        )
                        .await
                        .map_err(|e| e.to_problem_details())?;
                }
            }
        }
        if let Some(lane) = resolved_lane {
            effective_read_sensitive =
                effective_read_sensitive && lane.can_read_sensitive_payroll();
        }
        active_partner_ctx = Some(crate::partner_runtime::ActivePartnerContext {
            partner_firm_id: binding.partner_firm_id,
            staff_id: None,
            staff_identity_id: session.actor_id.to_string(),
            org_id: session.org_id.to_string(),
            staff_epoch: sess_staff_i64,
            assignment_epoch: binding.assignment_epoch,
            engagement_epoch: binding.engagement_epoch,
            lane_role: resolved_lane,
            assertion_expires_at_secs: None,
        });
    }

    // Transitive Control-Plane delegation verification (survives cold restarts with empty local caches).
    if let Some(ref epoch_repo) = state.partner_epoch_repo {
        epoch_repo
            .validate_cp_delegations_for_actor(session.org_id.as_str(), session.actor_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
    }

    Ok((
        TenantCtx {
            tenant_id: session.tenant_id,
            org_id: session.org_id,
            actor_id: session.actor_id,
            actor_kind: session.actor_kind,
            session_id: session.session_id,
            active_role_id: resolved_persona.active_persona,
            policy_epoch: session.policy_epoch,
            staff_epoch: session.staff_epoch,
            correlation_id,
            visible_direction_ids: session.visible_direction_ids,
            read_sensitive: effective_read_sensitive,
        },
        active_partner_ctx,
    ))
}

fn parse_pg_stored_receipt_outcome(status_code: u16, stored_json: String) -> StoredReceiptOutcome {
    if let Ok(StoredReceiptOutcome::StreamingArtifact(desc)) =
        serde_json::from_str::<StoredReceiptOutcome>(&stored_json)
    {
        return StoredReceiptOutcome::StreamingArtifact(desc);
    }
    StoredReceiptOutcome::UnaryJson {
        status_code,
        cached_response_jcs: stored_json,
    }
}

async fn build_replayed_response(
    state: &ApiState,
    ctx: &TenantCtx,
    held_shared_pod_permit: bool,
    req_headers: &axum::http::HeaderMap,
    outcome: StoredReceiptOutcome,
    commit_wal_lsn: Option<&str>,
) -> Response<Body> {
    match outcome {
        StoredReceiptOutcome::UnaryJson {
            status_code,
            cached_response_jcs,
        } => {
            let status = StatusCode::from_u16(status_code).unwrap_or(StatusCode::OK);
            let mut builder = Response::builder()
                .status(status)
                .header(CONTENT_TYPE, JSON_CONTENT_TYPE)
                .header("X-Idempotency-Replayed", "true");
            if let Some(lsn) = commit_wal_lsn
                && let Ok(hv) = HeaderValue::from_str(lsn)
            {
                builder = builder.header("X-Wal-Lsn", hv);
            }
            builder
                .body(Body::from(cached_response_jcs.into_bytes()))
                .unwrap_or_else(|_| Response::new(Body::empty()))
        }
        StoredReceiptOutcome::StreamingArtifact(desc) => {
            let range_hdr = req_headers.get(RANGE).and_then(|v| v.to_str().ok());
            if let Some(rh) = range_hdr {
                if let Some((start, end)) = parse_single_byte_range(rh, desc.content_length) {
                    match with_pg_custody_context(
                        ctx.clone(),
                        held_shared_pod_permit,
                        state.custody.get_blob_stream(
                            &ctx.org_id,
                            &desc.blob_ref,
                            Some(start),
                            Some(end),
                        ),
                    )
                    .await
                    {
                        Ok(slice) => {
                            let content_range =
                                format!("bytes {start}-{end}/{}", desc.content_length);
                            let mut builder = Response::builder()
                                .status(StatusCode::PARTIAL_CONTENT)
                                .header(CONTENT_TYPE, &desc.content_type)
                                .header(ACCEPT_RANGES, "bytes")
                                .header(CONTENT_RANGE, content_range)
                                .header(CONTENT_LENGTH, slice.len().to_string())
                                .header("X-Idempotency-Replayed", "true")
                                .header("X-Pinned-Watermark", &desc.pinned_watermark);
                            if let Ok(hv) = HeaderValue::from_str(&desc.sha256) {
                                builder = builder.header("X-Artifact-Sha256", hv);
                            }
                            if let Some(lsn) = commit_wal_lsn
                                && let Ok(hv) = HeaderValue::from_str(lsn)
                            {
                                builder = builder.header("X-Wal-Lsn", hv);
                            }
                            return builder
                                .body(Body::from(slice))
                                .unwrap_or_else(|_| Response::new(Body::empty()));
                        }
                        Err(prob) => return jcs_problem_response(&prob),
                    }
                }
                return Response::builder()
                    .status(StatusCode::RANGE_NOT_SATISFIABLE)
                    .header(CONTENT_RANGE, format!("bytes */{}", desc.content_length))
                    .body(Body::empty())
                    .unwrap_or_else(|_| Response::new(Body::empty()));
            }

            match with_pg_custody_context(
                ctx.clone(),
                held_shared_pod_permit,
                state
                    .custody
                    .get_blob_stream(&ctx.org_id, &desc.blob_ref, None, None),
            )
            .await
            {
                Ok(all_bytes) => {
                    let mut builder = Response::builder()
                        .status(StatusCode::OK)
                        .header(CONTENT_TYPE, &desc.content_type)
                        .header(ACCEPT_RANGES, "bytes")
                        .header(CONTENT_LENGTH, all_bytes.len().to_string())
                        .header("X-Idempotency-Replayed", "true")
                        .header("X-Pinned-Watermark", &desc.pinned_watermark)
                        .header("X-Artifact-Sha256", &desc.sha256);
                    if let Some(lsn) = commit_wal_lsn
                        && let Ok(hv) = HeaderValue::from_str(lsn)
                    {
                        builder = builder.header("X-Wal-Lsn", hv);
                    }
                    builder
                        .body(Body::from(all_bytes))
                        .unwrap_or_else(|_| Response::new(Body::empty()))
                }
                Err(prob) => jcs_problem_response(&prob),
            }
        }
    }
}
