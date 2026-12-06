//! Canonical RFC 8785 JCS HTTP wire responses, RFC 9457 Problem Details, lexical JSON scanner,
//! recursive Boundary-Free Payload Law, `X-Flex-Sibling-Token` (Ed25519 JWS 45s + JTI replay),
//! and `X-Axioma-Wire-Signature` (Ed25519 over JCS).

use std::collections::HashMap;
use std::sync::Mutex;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, LexicalJsonError, OrgId, ProblemDetails,
    ProblemViolation, TenantId, canonicalize_jcs_bytes, scan_json_strict,
};
use axum::body::Body;
use axum::http::header::{ALLOW, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Canonical JSON media type (`application/json; charset=utf-8`).
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
/// Canonical RFC 9457 media type (`application/problem+json; charset=utf-8`).
pub const PROBLEM_JSON_CONTENT_TYPE: &str = "application/problem+json; charset=utf-8";

/// Hard forbidden boundary field names in client JSON payloads and query params (`S03.01 §1.1`).
const FORBIDDEN_BOUNDARY_KEYS: &[&str] = &[
    "org_id",
    "orgId",
    "tenant_id",
    "tenantId",
    "actor_id",
    "actorId",
];

/// Metadata envelope emitted on every successful REST response (`S03.01 §3.2`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseMeta {
    /// Per-request correlation ULID (`cmd_...`).
    pub request_id: String,
    /// Optional command receipt ULID (`cmd_...`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmd_receipt_id: Option<String>,
    /// `true` when response was replayed from an already-completed `cmd_receipt`.
    pub idempotency_replayed: bool,
    /// Active RBAC/ABAC policy epoch.
    pub policy_epoch: u64,
    /// Optional keyset pagination cursor.
    pub next_cursor: Option<String>,
}

/// Canonical REST success response envelope (`data + meta`, strictly RFC 8785 JCS).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuccessEnvelope<T: Serialize> {
    /// Operation payload.
    pub data: T,
    /// Deterministic response metadata.
    pub meta: ResponseMeta,
}

const STATIC_JCS_PROBLEM_500: &[u8] = br#"{"category":"infra","code":"aifina.infra.upstream_unavailable","detail":"JCS serialization failed","retryable":false,"status":500,"title":"JCS Serialization Error","type":"urn:aifina:problem:infra:upstream-unavailable"}"#;

fn build_static_500_problem_response(body_bytes: Vec<u8>) -> Response<Body> {
    let mut resp = Response::new(Body::from(body_bytes));
    *resp.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static(PROBLEM_JSON_CONTENT_TYPE),
    );
    resp
}

fn jcs_serialization_error_response(err_detail: &str) -> Response<Body> {
    let problem = ProblemDetails::from_code(
        "aifina.infra.upstream_unavailable",
        format!("JCS response serialization failed: {err_detail}"),
    )
    .with_status(500);
    let bytes =
        canonicalize_jcs_bytes(&problem).unwrap_or_else(|_| STATIC_JCS_PROBLEM_500.to_vec());
    build_static_500_problem_response(bytes)
}

/// Serializes any value strictly via RFC 8785 JCS into an HTTP `Response<Body>`.
///
/// On JCS serialization failure (e.g. out-of-range integer or non-canonical value),
/// ALWAYS returns HTTP `500 Internal Server Error` with `application/problem+json; charset=utf-8`
/// and a valid RFC 9457 Problem Details body (never preserves the caller's original status code).
#[must_use]
pub fn jcs_json_response<T: Serialize>(
    status: StatusCode,
    payload: &T,
    extra_headers: &[(&'static str, String)],
) -> Response<Body> {
    let bytes = match canonicalize_jcs_bytes(payload) {
        Ok(b) => b,
        Err(err) => return jcs_serialization_error_response(&err.to_string()),
    };
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, JSON_CONTENT_TYPE);
    for (k, v) in extra_headers {
        if let Ok(hv) = HeaderValue::from_str(v) {
            builder = builder.header(*k, hv);
        }
    }
    builder
        .body(Body::from(bytes))
        .unwrap_or_else(|_| build_static_500_problem_response(STATIC_JCS_PROBLEM_500.to_vec()))
}

/// Serializes a [`ProblemDetails`] strictly via RFC 8785 JCS as `application/problem+json; charset=utf-8`.
#[must_use]
pub fn jcs_problem_response(problem: &ProblemDetails) -> Response<Body> {
    jcs_problem_response_with_headers(problem, None, None)
}

/// Serializes a [`ProblemDetails`] with optional `Retry-After` and/or `Allow` headers.
#[must_use]
pub fn jcs_problem_response_with_headers(
    problem: &ProblemDetails,
    retry_after_secs: Option<u64>,
    allow_header: Option<&str>,
) -> Response<Body> {
    let status = StatusCode::from_u16(problem.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let bytes = match canonicalize_jcs_bytes(problem) {
        Ok(b) => b,
        Err(err) => return jcs_serialization_error_response(&err.to_string()),
    };
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, PROBLEM_JSON_CONTENT_TYPE);
    if let Some(secs) = retry_after_secs
        && let Ok(hv) = HeaderValue::from_str(&secs.to_string())
    {
        builder = builder.header(RETRY_AFTER, hv);
    }
    if let Some(allow) = allow_header
        && let Ok(hv) = HeaderValue::from_str(allow)
    {
        builder = builder.header(ALLOW, hv);
    }
    builder
        .body(Body::from(bytes))
        .unwrap_or_else(|_| build_static_500_problem_response(STATIC_JCS_PROBLEM_500.to_vec()))
}

/// Runs the strict lexical JSON scanner BEFORE `serde_json` deserialization (`P1.5 §3.4`).
pub fn parse_json_body_strict(raw: &[u8]) -> Result<Value, ProblemDetails> {
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    if let Err(err) = scan_json_strict(raw) {
        return Err(match err {
            LexicalJsonError::UnsafeIntegerLiteral(tok) => ProblemDetails::from_code(
                "aifina.validation.unsafe_integer",
                format!("unquoted integer `{tok}` exceeds I-JSON ±(2^53 - 1)"),
            ),
            other => {
                ProblemDetails::from_code("aifina.validation.invalid_payload", other.to_string())
            }
        });
    }
    serde_json::from_slice(raw).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("malformed JSON payload: {e}"),
        )
    })
}

/// Returns `true` if `path` is exempt from the client Boundary-Free Payload Law.
#[must_use]
pub fn is_boundary_exempt_route(method: &str, path: &str) -> bool {
    (method == "POST" && path == "/api/v1/org/switch")
        || path.starts_with("/api/v1/partner/")
        || path.starts_with("/api/v1/seams/")
}

/// Recursively checks JSON objects and arrays at arbitrary nesting depth for forbidden boundary
/// arguments (`org_id`, `orgId`, `tenant_id`, `tenantId`, `actor_id`, `actorId`).
pub fn check_boundary_free_json(value: &Value, path_prefix: &str) -> Result<(), ProblemDetails> {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let full_path = if path_prefix.is_empty() {
                    k.clone()
                } else {
                    format!("{path_prefix}.{k}")
                };
                if FORBIDDEN_BOUNDARY_KEYS.contains(&k.as_str()) {
                    return Err(ProblemDetails::from_code(
                        "aifina.validation.boundary_arg_forbidden",
                        format!("forbidden boundary context field `{full_path}` in client payload"),
                    )
                    .with_violations(vec![ProblemViolation {
                        field: full_path,
                        code: "boundary_arg_forbidden".to_owned(),
                        message:
                            "tenant/org/actor context must never be supplied in client payload"
                                .to_owned(),
                    }]));
                }
                check_boundary_free_json(v, &full_path)?;
            }
            Ok(())
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                let elem_path = format!("{path_prefix}[{idx}]");
                check_boundary_free_json(item, &elem_path)?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// Checks URL query parameters for forbidden boundary arguments (`org_id`, `orgId`, etc.).
pub fn check_boundary_free_query(raw_query: Option<&str>) -> Result<(), ProblemDetails> {
    let Some(q) = raw_query else {
        return Ok(());
    };
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let key = pair.split('=').next().unwrap_or("");
        if FORBIDDEN_BOUNDARY_KEYS.contains(&key) {
            return Err(ProblemDetails::from_code(
                "aifina.validation.boundary_arg_forbidden",
                format!("forbidden boundary query parameter `{key}`"),
            ));
        }
    }
    Ok(())
}

/// Protected JWS header for `X-Flex-Sibling-Token` (`S03.02 §3.1`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiblingJwsHeader {
    /// Strictly `"EdDSA"`.
    pub alg: String,
    /// Strictly `"Ed25519"`.
    pub crv: String,
    /// Signing key identifier.
    pub kid: String,
    /// Strictly `"axioma.sibling+jwt"`.
    pub typ: String,
}

/// Claims payload inside `X-Flex-Sibling-Token` (`TTL <= 45s`, `±5s` clock skew).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SiblingJwsClaims {
    /// Issuer: strictly `"urn:axioma:flexcrm"`.
    pub iss: String,
    /// Audience: strictly `"urn:axioma:aifina"`.
    pub aud: String,
    /// Single-use replay-protected token ID (`60s` window).
    pub jti: String,
    /// Issued-at Unix epoch seconds.
    pub iat: i64,
    /// Expiration Unix epoch seconds (`exp - iat <= 45`).
    pub exp: i64,
    /// Target tenant/account ID.
    pub account_id: String,
    /// Target organization/company ID.
    pub company_id: String,
    /// Authenticated subject/actor ID.
    pub subject_id: String,
    /// Active role ID (`|active_persona| == 1`).
    pub active_role_id: String,
    /// FlexCRM policy epoch.
    pub crm_policy_epoch: u64,
    /// Expected AiFina policy epoch (mismatch -> `409 aifina.auth.policy_epoch_stale`).
    pub aifina_policy_epoch: u64,
    /// Actor kind (`"human"`, `"ai"`, `"service"`).
    pub actor_kind: String,
}

/// Thread-safe `JtiReplayStore` enforcing single-use `jti` within a 60-second window.
#[derive(Debug, Default)]
pub struct JtiReplayStore {
    seen: Mutex<HashMap<String, i64>>,
}

impl JtiReplayStore {
    /// Replay retention window in seconds (`60s`).
    pub const WINDOW_SECONDS: i64 = 60;

    /// Records `jti` if unseen within the active 60-second window; returns `Err` on replay.
    pub fn check_and_insert(&self, jti: &str, now_epoch_secs: i64) -> Result<(), ProblemDetails> {
        let mut guard = self.seen.lock().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "JTI replay store poisoned",
            )
        })?;
        guard.retain(|_, &mut expires_at| expires_at > now_epoch_secs);
        if guard.contains_key(jti) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                format!("X-Flex-Sibling-Token jti `{jti}` replayed within 60s window"),
            ));
        }
        guard.insert(jti.to_owned(), now_epoch_secs + Self::WINDOW_SECONDS);
        Ok(())
    }
}

/// Verified identity & claims extracted from a signed `X-Flex-Sibling-Token` Ed25519 JWS.
#[derive(Debug, Clone)]
pub struct VerifiedSiblingIdentity {
    /// Strictly parsed tenant ID (`ten_...`).
    pub tenant_id: TenantId,
    /// Strictly parsed organization ID (`org_...`).
    pub org_id: OrgId,
    /// Strictly parsed actor ID (`usr_...`).
    pub actor_id: ActorId,
    /// Verified actor classification (`Human`, `Ai`, `Service`).
    pub actor_kind: ActorKind,
    /// Original verified JWS claims payload.
    pub claims: SiblingJwsClaims,
}

/// Verifies an `X-Flex-Sibling-Token` Ed25519 JWS (`TTL <= 45s`, `±5s` clock skew, anti-replay `60s`,
/// strict identity claim parsing with zero fallback defaults, and per-organization `aifina_policy_epoch`
/// check -> `409`).
pub fn verify_flex_sibling_token(
    compact_jws: &str,
    verifying_keys: &HashMap<String, VerifyingKey>,
    replay_store: &JtiReplayStore,
    policy_epoch_for_org: impl FnOnce(&OrgId) -> u64,
    now_epoch_secs: i64,
) -> Result<VerifiedSiblingIdentity, ProblemDetails> {
    let parts: Vec<&str> = compact_jws.split('.').collect();
    if parts.len() != 3 {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "X-Flex-Sibling-Token must be compact 3-part JWS",
        ));
    }
    let header_bytes = URL_SAFE_NO_PAD.decode(parts[0]).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid JWS header base64url",
        )
    })?;
    let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid JWS payload base64url",
        )
    })?;
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid JWS signature base64url",
        )
    })?;

    let header: SiblingJwsHeader = serde_json::from_slice(&header_bytes).map_err(|_| {
        ProblemDetails::from_code("aifina.auth.unauthenticated", "malformed JWS header JSON")
    })?;
    if header.alg != "EdDSA" || header.crv != "Ed25519" || header.typ != "axioma.sibling+jwt" {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "unsupported JWS alg/crv/typ in X-Flex-Sibling-Token",
        ));
    }
    let Some(vk) = verifying_keys.get(&header.kid) else {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("unknown sibling signing kid `{}`", header.kid),
        ));
    };
    let sig_arr: [u8; 64] = sig_bytes.as_slice().try_into().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid Ed25519 signature length",
        )
    })?;
    let signing_input = format!("{}.{}", parts[0], parts[1]);
    let sig = Signature::from_bytes(&sig_arr);
    vk.verify_strict(signing_input.as_bytes(), &sig)
        .map_err(|_| {
            ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "X-Flex-Sibling-Token Ed25519 signature verification failed",
            )
        })?;

    let claims: SiblingJwsClaims = serde_json::from_slice(&payload_bytes).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "malformed sibling JWS claims",
        )
    })?;
    if claims.iss != "urn:axioma:flexcrm" || claims.aud != "urn:axioma:aifina" {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid iss/aud in X-Flex-Sibling-Token",
        ));
    }
    let ttl = claims.exp.saturating_sub(claims.iat);
    if ttl <= 0 || ttl > 45 {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("X-Flex-Sibling-Token TTL {ttl}s violates strict <= 45s cap"),
        ));
    }
    // Enforce ±5s clock skew tolerance around [iat, exp].
    if now_epoch_secs < claims.iat - 5 || now_epoch_secs > claims.exp + 5 {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "X-Flex-Sibling-Token expired or not yet valid (outside ±5s skew)",
        ));
    }
    if claims.jti.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "X-Flex-Sibling-Token missing jti",
        ));
    }
    if claims.active_role_id.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "PersonaContext violation: |active_persona| must equal 1",
        ));
    }

    // Strictly parse all signed identity claims BEFORE policy-epoch evaluation (zero default substitution!).
    let tenant_id = TenantId::parse(&claims.account_id).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("invalid account_id in X-Flex-Sibling-Token: {e}"),
        )
    })?;
    let org_id = OrgId::parse(&claims.company_id).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("invalid company_id in X-Flex-Sibling-Token: {e}"),
        )
    })?;
    let actor_id = ActorId::parse(&claims.subject_id).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("invalid subject_id in X-Flex-Sibling-Token: {e}"),
        )
    })?;
    let actor_kind = match claims.actor_kind.as_str() {
        "human" => ActorKind::Human,
        "ai" => ActorKind::Ai,
        "service" => ActorKind::Service,
        _ => {
            return Err(ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "invalid actor_kind in X-Flex-Sibling-Token",
            ));
        }
    };

    replay_store.check_and_insert(&claims.jti, now_epoch_secs)?;

    // Check `aifina_policy_epoch` strictly against the CLAIMED organization's active epoch!
    let current_policy_epoch = policy_epoch_for_org(&org_id);
    if claims.aifina_policy_epoch != current_policy_epoch {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            format!(
                "sibling token aifina_policy_epoch {} != active {} for org `{}`",
                claims.aifina_policy_epoch, current_policy_epoch, org_id
            ),
        ));
    }

    Ok(VerifiedSiblingIdentity {
        tenant_id,
        org_id,
        actor_id,
        actor_kind,
        claims,
    })
}

/// Verifies `X-Axioma-Wire-Signature: ed25519;kid=<id>;sig=<b64url>` over RFC 8785 JCS of `body`
/// (`S03.02 §1`).
pub fn verify_axioma_wire_signature(
    headers: &HeaderMap,
    raw_body: &[u8],
    verifying_keys: &HashMap<String, VerifyingKey>,
) -> Result<String, ProblemDetails> {
    let header_val = headers
        .get("X-Axioma-Wire-Signature")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.auth.unauthenticated",
                "missing X-Axioma-Wire-Signature header",
            )
        })?;

    let mut scheme = "";
    let mut kid = "";
    let mut sig_b64 = "";
    for part in header_val.split(';') {
        let p = part.trim();
        if p == "ed25519" {
            scheme = "ed25519";
        } else if let Some(v) = p.strip_prefix("kid=") {
            kid = v;
        } else if let Some(v) = p.strip_prefix("sig=") {
            sig_b64 = v;
        }
    }
    if scheme != "ed25519" || kid.is_empty() || sig_b64.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "malformed X-Axioma-Wire-Signature (expected ed25519;kid=...;sig=...)",
        ));
    }
    let Some(vk) = verifying_keys.get(kid) else {
        return Err(ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            format!("unknown wire signature kid `{kid}`"),
        ));
    };
    let sig_bytes = URL_SAFE_NO_PAD.decode(sig_b64).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid base64url in X-Axioma-Wire-Signature",
        )
    })?;
    let sig_arr: [u8; 64] = sig_bytes.as_slice().try_into().map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "invalid Ed25519 signature byte length",
        )
    })?;
    let sig = Signature::from_bytes(&sig_arr);

    // Canonicalize JSON payload via RFC 8785 JCS before verifying Ed25519 signature.
    let canonical_bytes = if raw_body.is_empty() {
        b"null".to_vec()
    } else {
        let val = parse_json_body_strict(raw_body)?;
        canonicalize_jcs_bytes(&val).map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?
    };

    vk.verify_strict(&canonical_bytes, &sig).map_err(|_| {
        ProblemDetails::from_code(
            "aifina.auth.unauthenticated",
            "X-Axioma-Wire-Signature Ed25519 verification failed over RFC 8785 JCS payload",
        )
    })?;
    Ok(kid.to_owned())
}

/// Generates a fresh request correlation ID (`cmd_...`).
#[must_use]
pub fn next_correlation_id() -> CommandReceiptId {
    CommandReceiptId::generate()
}
