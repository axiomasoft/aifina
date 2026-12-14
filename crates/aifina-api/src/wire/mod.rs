//! Canonical RFC 8785 JCS HTTP wire responses, RFC 9457 Problem Details, lexical JSON scanner,
//! recursive Boundary-Free Payload Law, `X-Sibling-Token` (Ed25519 JWS 45s + JTI replay),
//! and `X-Axioma-Wire-Signature` (Ed25519 over method, target, timestamp, nonce and JCS body).

#[cfg(test)]
use crate::ApiState;
#[cfg(test)]
#[path = "../../tests/support/sibling_host.rs"]
pub(crate) mod sibling_host;
#[cfg(test)]
mod sibling_smoke;
mod signatures;
pub use signatures::JtiReplayStore;
pub use signatures::SiblingJwsClaims;
pub use signatures::SiblingJwsHeader;
pub use signatures::VerifiedSiblingIdentity;
pub use signatures::WIRE_SIGNATURE_MAX_SKEW_SECS;
pub use signatures::WireSignatureInput;
#[cfg(test)]
pub(crate) use signatures::sibling_token_tests::token as sibling_test_token;
pub use signatures::verify_axioma_wire_signature;

use std::collections::HashMap;
use std::sync::Mutex;

use aifina_authz::BoundaryFreePayloadValidator;
use aifina_core::{
    CommandReceiptId, LexicalJsonError, OrgId, ProblemDetails, canonicalize_jcs_bytes,
    scan_json_strict,
};
use axum::body::Body;
use axum::http::header::{ALLOW, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderMap, HeaderValue, Response, StatusCode};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Verify the original internal-ID contract for callers supplying their own epoch and replay guard.
pub fn verify_sibling_token(
    compact_jws: &str,
    verifying_keys: &HashMap<String, VerifyingKey>,
    replay_store: &JtiReplayStore,
    policy_epoch_for_org: impl FnOnce(&OrgId) -> u64,
    now_epoch_secs: i64,
) -> Result<VerifiedSiblingIdentity, ProblemDetails> {
    use aifina_bridges::sibling::{Identity, invalid, verify};
    let verified = verify(
        compact_jws,
        verifying_keys,
        &aifina_bridges::sibling::SiblingPolicy::default(),
        now_epoch_secs,
    )?;
    let Identity::Local(tenant_id, org_id, actor_id) = verified.identity() else {
        return Err(invalid("external identity requires sibling admission"));
    };
    verified.check_epoch(policy_epoch_for_org(org_id))?;
    let claims = verified.legacy_claims()?;
    replay_store
        .check_and_insert(&claims.jti, now_epoch_secs)
        .map_err(|e| match e.status {
            401 => aifina_bridges::sibling::replayed(),
            _ => aifina_bridges::sibling::unavailable(e.detail),
        })?;
    Ok(VerifiedSiblingIdentity {
        tenant_id: tenant_id.clone(),
        org_id: org_id.clone(),
        actor_id: actor_id.clone(),
        actor_kind: verified.actor_kind(),
        claims,
    })
}

/// Canonical JSON media type (`application/json; charset=utf-8`).
pub const JSON_CONTENT_TYPE: &str = "application/json; charset=utf-8";
/// Canonical RFC 9457 media type (`application/problem+json; charset=utf-8`).
pub const PROBLEM_JSON_CONTENT_TYPE: &str = "application/problem+json; charset=utf-8";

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

tokio::task_local! {
    pub(crate) static REQUEST_CORRELATION_ID: CommandReceiptId;
}

const INTERNAL_ERROR_DETAIL: &str = "Internal server error";
const STATIC_JCS_PROBLEM_500: &[u8] = br#"{"category":"infra","code":"aifina.infra.upstream_unavailable","detail":"Internal server error","retryable":false,"status":500,"title":"JCS Serialization Error","type":"urn:aifina:problem:infra:upstream-unavailable"}"#;

fn build_static_500_problem_response(body_bytes: Vec<u8>) -> Response<Body> {
    let mut resp = Response::new(Body::from(body_bytes));
    *resp.status_mut() = StatusCode::INTERNAL_SERVER_ERROR;
    resp.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static(PROBLEM_JSON_CONTENT_TYPE),
    );
    resp
}

pub(crate) fn wire_error_response(err: impl std::fmt::Display) -> Response<Body> {
    let mut problem =
        ProblemDetails::from_code("aifina.infra.upstream_unavailable", err.to_string());
    redact_internal_detail(&mut problem);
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
        Err(err) => return wire_error_response(err),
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
        .unwrap_or_else(wire_error_response)
}

/// Remove driver and request diagnostics before crossing HTTP or the native bridge.
pub fn redact_internal_detail(problem: &mut ProblemDetails) {
    let correlation_id = problem.correlation_id.get_or_insert_with(|| {
        REQUEST_CORRELATION_ID
            .try_with(ToString::to_string)
            .unwrap_or_else(|_| next_correlation_id().to_string())
    });
    tracing::error!(
        code = %problem.code,
        correlation_id = %correlation_id,
        "internal error returned to client"
    );
    problem.instance = None;
    problem.hint = None;
    problem.violations.clear();
    problem.status = 500;
    problem.detail = INTERNAL_ERROR_DETAIL.to_owned();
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
    let mut redacted;
    let problem = if status == StatusCode::INTERNAL_SERVER_ERROR {
        redacted = problem.clone();
        redact_internal_detail(&mut redacted);
        &redacted
    } else {
        problem
    };
    #[derive(serde::Serialize)]
    struct ResponseProblem<'a> {
        #[serde(flatten)]
        problem: &'a ProblemDetails,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<&'a str>,
    }
    let reason = problem
        .violations
        .iter()
        .find(|v| v.field == "reason")
        .map(|v| v.code.as_str());
    let bytes = match canonicalize_jcs_bytes(&ResponseProblem { problem, reason }) {
        Ok(b) => b,
        Err(err) => return wire_error_response(err),
    };
    let mut builder = Response::builder()
        .status(status)
        .header(CONTENT_TYPE, PROBLEM_JSON_CONTENT_TYPE);
    if matches!(
        problem.code.as_str(),
        "aifina.auth.policy_epoch_stale" | "axioma.auth.policy_epoch_stale"
    ) && let Some(epoch) = problem.violations.iter().find(|v| {
        matches!(
            v.field.as_str(),
            "aifina_policy_epoch" | "target_policy_epoch"
        ) && v.code == "current_epoch"
    }) && let Ok(epoch) = epoch.message.parse::<u64>()
    {
        builder = builder.header("X-Axioma-Current-Policy-Epoch", epoch);
    }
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
        .unwrap_or_else(wire_error_response)
}

/// Enforce the same single-range contract on original downloads and receipt replay.
pub(crate) fn requested_byte_range(
    headers: &HeaderMap,
    len: u64,
) -> Result<Option<(u64, u64)>, Response<Body>> {
    use axum::http::header::{CONTENT_RANGE, RANGE};

    let mut values = headers.get_all(RANGE).iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_none()
        && let Ok(raw) = value.to_str()
        && let Some(range) = crate::idempotency::parse_single_byte_range(raw, len)
    {
        return Ok(Some(range));
    }
    let problem = ProblemDetails::from_code(
        "aifina.http.range_not_satisfiable",
        "Expected one satisfiable byte range",
    )
    .with_status(416);
    let mut response = jcs_problem_response(&problem);
    if let Ok(value) = HeaderValue::from_str(&format!("bytes */{len}")) {
        response.headers_mut().insert(CONTENT_RANGE, value);
    }
    Err(response)
}

/// Runs the strict lexical JSON scanner BEFORE `serde_json` deserialization (`P1.5 §3.4`).
pub fn parse_json_body_strict(raw: &[u8]) -> Result<Value, ProblemDetails> {
    if raw.is_empty() {
        return Ok(Value::Null);
    }
    if let Err(err) = scan_json_strict(raw) {
        return Err(match err {
            LexicalJsonError::UnsafeIntegerLiteral(_) => ProblemDetails::from_code(
                "aifina.validation.unsafe_integer",
                "unquoted integer exceeds I-JSON ±(2^53 - 1)",
            ),
            _ => ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "invalid I-JSON payload",
            ),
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
    BoundaryFreePayloadValidator::is_exempt_route(method, path)
}

/// Recursively checks JSON objects and arrays at arbitrary nesting depth for forbidden boundary
/// arguments (`org_id`, `orgId`, `tenant_id`, `tenantId`, `actor_id`, `actorId`, `company_id`,
/// `placement_epoch`, `policy_epoch`, etc.).
pub fn check_boundary_free_json(value: &Value, path_prefix: &str) -> Result<(), ProblemDetails> {
    BoundaryFreePayloadValidator::validate_json(value, path_prefix)
}

/// Checks URL query parameters for forbidden boundary arguments (`org_id`, `orgId`, etc.).
pub fn check_boundary_free_query(raw_query: Option<&str>) -> Result<(), ProblemDetails> {
    BoundaryFreePayloadValidator::validate_query(raw_query)
}

/// Generates a fresh request correlation ID (`cmd_...`).
#[must_use]
pub fn next_correlation_id() -> CommandReceiptId {
    CommandReceiptId::generate()
}

#[cfg(test)]
mod problem_response_tests {
    use super::*;
    use http_body_util::BodyExt;

    async fn body_json(response: Response<Body>) -> Result<Value, Box<dyn std::error::Error>> {
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok(serde_json::from_slice(&bytes)?)
    }

    #[tokio::test]
    async fn invalid_and_repeated_byte_ranges_have_one_canonical_response()
    -> Result<(), Box<dyn std::error::Error>> {
        use axum::http::header::{CONTENT_RANGE, RANGE};
        let mut headers = HeaderMap::new();
        assert!(matches!(requested_byte_range(&headers, 12), Ok(None)));
        headers.append(RANGE, HeaderValue::from_static("bytes=-2"));
        assert!(matches!(
            requested_byte_range(&headers, 12),
            Ok(Some((10, 11)))
        ));
        headers.append(RANGE, HeaderValue::from_static("bytes=1-3"));
        for bad in [
            None,
            Some(HeaderValue::from_static("bytes=12-")),
            Some(HeaderValue::from_bytes(&[255])?),
        ] {
            if let Some(value) = bad {
                headers.insert(RANGE, value);
            }
            let response = requested_byte_range(&headers, 12).expect_err("invalid single range");
            assert_eq!(response.status(), StatusCode::RANGE_NOT_SATISFIABLE);
            assert_eq!(response.headers()[CONTENT_RANGE], "bytes */12");
            assert_eq!(response.headers()[CONTENT_TYPE], PROBLEM_JSON_CONTENT_TYPE);
            let bytes = response.into_body().collect().await?.to_bytes();
            let body: Value = serde_json::from_slice(&bytes)?;
            assert_eq!(body["status"], 416);
            assert_eq!(canonicalize_jcs_bytes(&body)?, bytes);
        }
        Ok(())
    }

    #[tokio::test]
    async fn internal_error_detail_stays_on_the_server() -> Result<(), Box<dyn std::error::Error>> {
        let leaked =
            "error returned from database: invalid input syntax for type bigint: \"7701234567\"";
        let mut problem =
            ProblemDetails::from_code("aifina.ledger.storage_error", leaked).with_status(500);
        problem.hint = Some(leaked.to_owned());
        problem.instance = Some(leaked.to_owned());
        let response = jcs_problem_response(&problem);
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let body = body_json(response).await?;
        assert_eq!(body["detail"], "Internal server error");
        assert!(!body.to_string().contains("7701234567"));
        assert!(
            body["correlationId"]
                .as_str()
                .is_some_and(|id| CommandReceiptId::parse(id).is_ok())
        );
        assert_eq!(body["code"], "aifina.ledger.storage_error");
        Ok(())
    }

    #[test]
    fn lexical_diagnostics_do_not_repeat_request_fields() {
        for raw in [
            r#"{"value":98765432101234567}"#,
            r#"{"98765432101234567":0,"98765432101234567":1}"#,
        ] {
            let problem = parse_json_body_strict(raw.as_bytes()).expect_err("invalid I-JSON");
            assert!(!problem.detail.contains("98765432101234567"));
        }
    }

    #[tokio::test]
    async fn non_internal_problem_responses_preserve_details_and_headers()
    -> Result<(), Box<dyn std::error::Error>> {
        for (code, status, detail) in [
            (
                "aifina.validation.invalid_payload",
                422,
                "amount must be a string",
            ),
            (
                "aifina.infra.upstream_unavailable",
                503,
                "OS vault unavailable",
            ),
        ] {
            let problem = ProblemDetails::from_code(code, detail).with_status(status);
            let retry_after = (status == 503).then_some(5);
            let response = jcs_problem_response_with_headers(&problem, retry_after, None);
            assert_eq!(response.status().as_u16(), status);
            assert_eq!(
                response
                    .headers()
                    .get(RETRY_AFTER)
                    .and_then(|v| v.to_str().ok()),
                retry_after.map(|_| "5")
            );
            assert_eq!(body_json(response).await?, serde_json::to_value(problem)?);
        }
        Ok(())
    }
}

#[cfg(test)]
mod close_tests {
    use super::*;
    #[tokio::test]
    async fn quarantine_refusal_preserves_reason_and_repair_hint() {
        let p = aifina_ledger::domain::month_close::precheck::SubledgerDebt::Quarantine.refusal();
        let response = jcs_problem_response(&p);
        assert_eq!(response.status(), StatusCode::CONFLICT);
        assert_eq!(response.headers()[CONTENT_TYPE], PROBLEM_JSON_CONTENT_TYPE);
        let b = axum::body::to_bytes(response.into_body(), 8192)
            .await
            .unwrap();
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(v["code"], "aifina.ledger.period_closed");
        assert_eq!(v["reason"], "finbridge_quarantine_non_empty");
        assert!(v["hint"].as_str().unwrap().contains("reconcile"));
    }
}
