//! B38 financial-action-result v1 HTTP recovery, binding checks, Origin guard, and compatibility (B46b).
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use aifina_core::{ActorKind, ProblemDetails, canonicalize_jcs_string, jcs_sha256_hex};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, Method, StatusCode},
    response::Response,
    routing::get,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::{
    idempotency::{ReceiptState, StoredReceiptOutcome, validate_idempotency_key},
    middleware::PipelineRequestContext,
    router::ApiState,
    wire::{jcs_json_response, jcs_problem_response},
};

#[cfg(test)]
#[path = "action_results_tests.rs"]
mod tests;

/// Canonical HTTP read-only recovery route for B38 action results.
pub(crate) const ROUTE_PATH: &str = "/api/v1/actions/{attemptKey}/result";
/// HTTP header carrying the caller's B38 client contract version.
pub(crate) const CLIENT_VERSION_HEADER: &str = "X-Aifina-Client-Version";
/// HTTP header carrying the caller's REST API contract version.
pub(crate) const API_VERSION_HEADER: &str = "AiFina-Version";
/// REST API contract version supported by this server.
pub(crate) const SUPPORTED_API_VERSION: &str = "2026-10-01";
/// B38 contract version supported by this API.
pub(crate) const CONTRACT_VERSION: &str = "1";
/// Core contract implementation version reported in compatibility probes.
pub(crate) const CORE_VERSION: &str = "1.0";

/// Compatibility classification matching `contracts/schemas/financial-action-result.v1.schema.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CompatibilityDecision {
    pub(crate) mode: &'static str,
    pub(crate) write_allowed: bool,
    pub(crate) read_allowed: bool,
    pub(crate) action_prompt: Option<&'static str>,
}

/// Evaluates compatibility between an HTTP client contract version and core `1.0`.
#[must_use]
pub(crate) fn evaluate_compatibility(client_version: &str) -> CompatibilityDecision {
    match client_version.trim() {
        "1" | "1.0" => CompatibilityDecision {
            mode: "new_client_new_core",
            write_allowed: true,
            read_allowed: true,
            action_prompt: None,
        },
        "0.9" => CompatibilityDecision {
            mode: "old_client_new_core",
            write_allowed: false,
            read_allowed: true,
            action_prompt: Some("read prior outcome allowed; upgrade client for new writes"),
        },
        _ => CompatibilityDecision {
            mode: "incompatible_client_core",
            write_allowed: false,
            read_allowed: false,
            action_prompt: Some("use supported client entry for contract v1"),
        },
    }
}

/// Enforces `AiFina-Version` and `X-Aifina-Client-Version` compatibility at admission before dispatching mutations.
pub(crate) fn check_admission_client_version(
    headers: &HeaderMap,
    method: &Method,
    path: &str,
) -> Result<(), ProblemDetails> {
    if let Some(raw_value) = headers.get(API_VERSION_HEADER) {
        let raw_api_ver = raw_value.to_str().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.contract.incompatible_version",
                format!("AiFina-Version header must be valid ASCII for {method} {path}"),
            )
            .with_status(426)
            .with_hint(format!(
                "upgrade client to AiFina-Version {SUPPORTED_API_VERSION} before continuing"
            ))
        })?;
        let trimmed = raw_api_ver.trim();
        if trimmed != SUPPORTED_API_VERSION {
            return Err(ProblemDetails::from_code(
                "aifina.contract.incompatible_version",
                format!(
                    "AiFina-Version '{trimmed}' is not supported for {method} {path}; expected '{SUPPORTED_API_VERSION}'"
                ),
            )
            .with_status(426)
            .with_hint(format!(
                "upgrade client to AiFina-Version {SUPPORTED_API_VERSION} before continuing"
            )));
        }
    }
    let Some(raw) = headers
        .get(CLIENT_VERSION_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        return Ok(());
    };
    let compat = evaluate_compatibility(raw);
    let is_safe = matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    if (is_safe && compat.read_allowed) || (!is_safe && compat.write_allowed) {
        return Ok(());
    }
    let attempt_hint = headers
        .get("Idempotency-Key")
        .and_then(|v| v.to_str().ok())
        .map_or_else(
            || ROUTE_PATH.to_owned(),
            |k| format!("/api/v1/actions/{k}/result"),
        );
    let prompt = compat
        .action_prompt
        .unwrap_or("use supported client entry for contract v1");
    Err(ProblemDetails::from_code(
        "aifina.contract.incompatible_version",
        format!(
            "clientVersion '{raw}' is not permitted for {method} {path} (mode={}, writeAllowed={}, readAllowed={})",
            compat.mode, compat.write_allowed, compat.read_allowed
        ),
    )
    .with_status(426)
    .with_hint(format!("{prompt}; readPath={attempt_hint}")))
}

/// Stored binding metadata recorded by `dispatch_idempotent_command` for B38 recovery by key.
#[derive(Debug, Clone)]
pub(crate) struct ActionAttemptRecord {
    pub(crate) org_id: String,
    pub(crate) command_key: String,
    pub(crate) idempotency_command_key: String,
    pub(crate) attempt_key: String,
    pub(crate) actor_id: String,
    pub(crate) actor_kind: ActorKind,
    pub(crate) role_id: String,
    pub(crate) session_id: String,
    pub(crate) policy_epoch: u64,
    pub(crate) intent_digest: String,
    pub(crate) receipt_id: Option<String>,
    pub(crate) object_id: Option<String>,
    pub(crate) client_version: String,
    pub(crate) response_jcs: Option<String>,
}

/// Thread-safe in-process registry of B38 attempt metadata keyed by `(org_id, attempt_key)`.
#[derive(Debug, Default)]
pub(crate) struct ActionAttemptRegistry {
    records: Mutex<BTreeMap<(String, String), ActionAttemptRecord>>,
}

impl ActionAttemptRegistry {
    /// Records an attempt before dispatch (leaving `receipt_id = None` while in flight/ambiguous).
    pub(crate) fn record_pending(&self, rec: ActionAttemptRecord) {
        if let Ok(mut guard) = self.records.lock() {
            let key = (rec.org_id.clone(), rec.attempt_key.clone());
            guard.entry(key).or_insert(rec);
        }
    }

    /// Marks a recorded attempt as committed with its exact receipt ID and frozen canonical JCS body.
    pub(crate) fn mark_committed(
        &self,
        org_id: &str,
        attempt_key: &str,
        receipt_id: String,
        response_jcs: String,
        object_id: Option<String>,
    ) {
        if let Ok(mut guard) = self.records.lock()
            && let Some(rec) = guard.get_mut(&(org_id.to_owned(), attempt_key.to_owned()))
        {
            rec.receipt_id = Some(receipt_id);
            rec.response_jcs = Some(response_jcs);
            if object_id.is_some() {
                rec.object_id = object_id;
            }
        }
    }

    /// Looks up an attempt strictly inside the caller's organization boundary.
    pub(crate) fn lookup(&self, org_id: &str, attempt_key: &str) -> Option<ActionAttemptRecord> {
        self.records
            .lock()
            .ok()
            .and_then(|g| g.get(&(org_id.to_owned(), attempt_key.to_owned())).cloned())
    }
}

/// Computes canonical `sha256:<64-hex>` digest from a JSON payload via `aifina_core::jcs_sha256_hex`.
#[must_use]
pub(crate) fn payload_intent_digest(body: &Value) -> String {
    let hex = jcs_sha256_hex(body).unwrap_or_else(|_| "0".repeat(64));
    format!("sha256:{hex}")
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new().route(ROUTE_PATH, get(handle_get_action_result))
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ActionResultQuery {
    #[serde(default)]
    client_version: Option<String>,
    #[serde(default)]
    command_key: Option<String>,
    #[serde(default)]
    intent_digest: Option<String>,
    #[serde(default)]
    expected_policy_epoch: Option<u64>,
    #[serde(default)]
    expected_session_id: Option<String>,
    #[serde(default)]
    prior_attempt_key: Option<String>,
}

fn actor_kind_wire(kind: ActorKind) -> &'static str {
    match kind {
        ActorKind::Human => "human",
        ActorKind::Ai => "ai_assistant",
        ActorKind::Service => "system_worker",
    }
}

fn is_valid_wire_money(v: &Value) -> bool {
    let Some(obj) = v.as_object() else {
        return false;
    };
    obj.len() == 2
        && obj
            .get("minor")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        && obj
            .get("currency")
            .and_then(Value::as_str)
            .is_some_and(|c| c.len() == 3 && c.bytes().all(|b| b.is_ascii_uppercase()))
}

fn is_prefixed_ulid(s: &str) -> bool {
    let Some((prefix, rest)) = s.split_once('_') else {
        return false;
    };
    prefix.len() == 3
        && prefix.bytes().all(|b| b.is_ascii_lowercase())
        && rest.len() == 26
        && rest.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub(crate) fn verify_origin_if_present(headers: &HeaderMap) -> Result<(), ProblemDetails> {
    let Some(origin) = headers.get("Origin").and_then(|v| v.to_str().ok()) else {
        return Ok(());
    };
    let allowlist = std::env::var("AIFINA_BFF_ALLOWED_ORIGINS").ok();
    if crate::router::bff_auth::bff_origin_allowed_with_list(Some(origin), allowlist.as_deref()) {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.auth.origin_forbidden",
            "Origin is not allowed to read action results",
        )
        .with_status(403))
    }
}

/// Reads a B38 `financial-action-result.v1` outcome by `attemptKey` after response loss or role switch.
pub(crate) async fn handle_get_action_result(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Path(attempt_key): Path<String>,
    Query(query): Query<ActionResultQuery>,
    headers: HeaderMap,
) -> Response {
    let corr = pctx.tenant_ctx.correlation_id.to_string();
    if let Err(prob) = verify_origin_if_present(&headers) {
        return jcs_problem_response(&prob.with_correlation_id(corr));
    }
    if let Err(prob) = validate_idempotency_key(Some(&attempt_key)) {
        return jcs_problem_response(&prob.with_correlation_id(corr));
    }

    let client_version = query
        .client_version
        .as_deref()
        .or_else(|| {
            headers
                .get(CLIENT_VERSION_HEADER)
                .and_then(|v| v.to_str().ok())
        })
        .unwrap_or(CORE_VERSION);
    let compat = evaluate_compatibility(client_version);
    if !compat.read_allowed {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.contract.incompatible_version",
                format!(
                    "clientVersion '{client_version}' is incompatible with core '{CORE_VERSION}' (mode={}, writeAllowed=false, readAllowed=false, attemptKey={attempt_key})",
                    compat.mode
                ),
            )
            .with_status(426)
            .with_hint(format!(
                "{}; readPath=/api/v1/actions/{attempt_key}/result",
                compat
                    .action_prompt
                    .unwrap_or("use supported client entry for contract v1")
            ))
            .with_correlation_id(corr),
        );
    }

    let ctx = &pctx.tenant_ctx;
    if let Some(expected_epoch) = query.expected_policy_epoch
        && expected_epoch != ctx.policy_epoch
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_revoked",
                "details withheld after policy_epoch change",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    }

    let Some(record) = state
        .action_attempts
        .lookup(ctx.org_id.as_str(), &attempt_key)
    else {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.action_result.not_found",
                "no committed or pending action found for attemptKey in current organization",
            )
            .with_status(404)
            .with_correlation_id(corr),
        );
    };

    if record.policy_epoch != ctx.policy_epoch {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_revoked",
                "details withheld after policy_epoch change",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    }
    if record.role_id != ctx.active_role_id {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "role does not match original attempt binding",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    }
    if record.actor_id != ctx.actor_id.as_str() {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "actor does not match original attempt binding",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    }
    if query
        .expected_session_id
        .as_deref()
        .is_some_and(|s| s != record.session_id)
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.auth.session_mismatch",
                "confirmation proof cannot transfer to another session",
            )
            .with_status(403)
            .with_correlation_id(corr),
        );
    }
    if query
        .command_key
        .as_deref()
        .is_some_and(|k| k != record.command_key)
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "attemptKey is bound to a different command action",
            )
            .with_status(409)
            .with_correlation_id(corr),
        );
    }
    if query
        .intent_digest
        .as_deref()
        .is_some_and(|d| d != record.intent_digest)
    {
        return jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.idempotency.payload_mismatch",
                "attemptKey is bound to a different payload intentDigest",
            )
            .with_status(409)
            .with_correlation_id(corr),
        );
    }

    let idemp_cmd_key = if record.idempotency_command_key.is_empty() {
        record.command_key.as_str()
    } else {
        record.idempotency_command_key.as_str()
    };
    let idemp_state =
        state
            .idempotency
            .inspect_state(&record.org_id, idemp_cmd_key, &record.attempt_key);
    let placement = if state.placement_router.is_some() {
        "cloud_pg19"
    } else {
        "local_sqlite3mc"
    };

    let mut env = Map::new();
    env.insert("contractVersion".into(), json!(CONTRACT_VERSION));
    env.insert("envelopeKind".into(), json!("action_result"));
    env.insert("orgId".into(), json!(record.org_id));
    env.insert("placement".into(), json!(placement));
    env.insert("role".into(), json!(record.role_id));
    env.insert(
        "actorKind".into(),
        json!(actor_kind_wire(record.actor_kind)),
    );
    env.insert("policyEpoch".into(), json!(record.policy_epoch));
    env.insert("subjectId".into(), json!(record.actor_id));
    env.insert("action".into(), json!("read_by_key"));
    if let Some(obj) = record.object_id.as_deref()
        && is_prefixed_ulid(obj)
    {
        env.insert("objectId".into(), json!(obj));
    }
    env.insert("attemptKey".into(), json!(record.attempt_key));
    env.insert("priorAttemptKey".into(), json!(query.prior_attempt_key));
    env.insert("intentDigest".into(), json!(record.intent_digest));
    env.insert("clientVersion".into(), json!(client_version));
    env.insert("coreVersion".into(), json!(CORE_VERSION));

    let (cached_status, cached_root): (Option<u16>, Option<Value>) = match &idemp_state {
        Some(ReceiptState::Completed {
            outcome:
                StoredReceiptOutcome::UnaryJson {
                    status_code,
                    cached_response_jcs,
                },
        }) => (
            Some(*status_code),
            serde_json::from_str::<Value>(cached_response_jcs).ok(),
        ),
        _ => (
            None,
            record
                .response_jcs
                .as_deref()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok()),
        ),
    };
    let cached_data: Option<Value> = cached_root.as_ref().and_then(|v| v.get("data").cloned());

    match (idemp_state, record.receipt_id.is_some()) {
        (Some(ReceiptState::Ambiguous { .. } | ReceiptState::Committing { .. }), _) => {
            env.insert("receiptId".into(), json!(null));
            env.insert("result".into(), json!("unknown_outcome"));
            env.insert("effects".into(), json!(0));
            env.insert("idempotencyReplayed".into(), json!(false));
            env.insert("paymentState".into(), json!("unconfirmed"));
            env.insert("cancelAllowed".into(), json!(false));
            env.insert("retryAllowed".into(), json!(false));
        }
        (Some(ReceiptState::InProgress { .. }), _) => {
            env.insert("receiptId".into(), json!(null));
            env.insert("result".into(), json!("queued"));
            env.insert("effects".into(), json!(0));
            env.insert("idempotencyReplayed".into(), json!(false));
            env.insert("paymentState".into(), json!("unconfirmed"));
            env.insert("cancelAllowed".into(), json!(false));
            env.insert("retryAllowed".into(), json!(false));
        }
        (Some(ReceiptState::Completed { .. }), _) | (None, true) => {
            env.insert("receiptId".into(), json!(record.receipt_id));
            env.insert("effects".into(), json!(1));
            env.insert("idempotencyReplayed".into(), json!(true));
            if record.command_key == aifina_treasury::adapters::sql::treasury_requests::APPROVE
                || record.command_key
                    == aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REREVIEW
            {
                let status = cached_data
                    .as_ref()
                    .and_then(|v| v.get("status"))
                    .and_then(Value::as_str)
                    .unwrap_or("APPROVED_IN_CALENDAR");
                let (result, order_state, cancel_allowed) = if status == "ESCALATED_CFO" {
                    ("waiting_cfo", "none", true)
                } else if status == "BEC_HOLD" {
                    ("rejected_no_effect", "none", false)
                } else {
                    ("reserved", "draft", true)
                };
                env.insert("result".into(), json!(result));
                env.insert("orderState".into(), json!(order_state));
                env.insert("paymentState".into(), json!("unconfirmed"));
                env.insert("cancelAllowed".into(), json!(cancel_allowed));
                env.insert("retryAllowed".into(), json!(false));
                if let Some(res) = cached_data.as_ref() {
                    for (src, dst) in [
                        ("availableBefore", "availableBefore"),
                        ("overAmount", "over"),
                        ("reservedAfter", "reservedAfter"),
                    ] {
                        if let Some(money) = res.get(src)
                            && is_valid_wire_money(money)
                        {
                            env.insert(dst.into(), money.clone());
                        }
                    }
                    if let Some(role) = res.get("nextApproverRole").and_then(Value::as_str) {
                        env.insert("nextApproverRole".into(), json!(role));
                    }
                    if let Some(reason) = res.get("reason").and_then(Value::as_str) {
                        env.insert("reason".into(), json!(reason));
                    }
                }
            } else if matches!(
                record.command_key.as_str(),
                aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REJECT
                    | aifina_treasury::adapters::sql::treasury_requests::ESCALATION_CANCEL_REPLACE
                    | aifina_treasury::adapters::sql::treasury_requests::REPLACE
            ) {
                let result = if record.command_key
                    == aifina_treasury::adapters::sql::treasury_requests::ESCALATION_REJECT
                {
                    "rejected_no_effect"
                } else {
                    "cancelled_replaced"
                };
                env.insert("result".into(), json!(result));
                env.insert("orderState".into(), json!("none"));
                env.insert("paymentState".into(), json!("unconfirmed"));
                env.insert("cancelAllowed".into(), json!(false));
                env.insert("retryAllowed".into(), json!(false));
                if let Some(res) = cached_data.as_ref() {
                    for (src, dst) in [
                        ("reservedAfter", "reservedAfter"),
                        ("releasedAmount", "releasedAmount"),
                    ] {
                        if let Some(money) = res.get(src)
                            && is_valid_wire_money(money)
                        {
                            env.insert(dst.into(), money.clone());
                        }
                    }
                    for field in [
                        "reason",
                        "newRequestId",
                        "newStatus",
                        "newState",
                        "linkedPreviousRequestId",
                    ] {
                        if let Some(val) = res.get(field)
                            && !val.is_null()
                        {
                            env.insert(field.into(), val.clone());
                        }
                    }
                }
            } else if record.command_key == aifina_store_sqlite::engines::ukep::SUBMIT {
                env.insert("result".into(), json!("accepted"));
                env.insert("retryAllowed".into(), json!(false));
                if let Some(res) = cached_data.as_ref() {
                    if let Some(st) = res.get("status").and_then(Value::as_str) {
                        env.insert("signatureStatus".into(), json!(st));
                    }
                    for field in [
                        "signedOriginalRef",
                        "payloadStreebog256",
                        "certThumbprint",
                        "mandateId",
                    ] {
                        if let Some(val) = res.get(field)
                            && !val.is_null()
                        {
                            env.insert(field.into(), val.clone());
                        }
                    }
                }
            } else if record.command_key == aifina_store_sqlite::engines::edo_commands::REPLY
                || record.command_key == aifina_store_sqlite::engines::edo_commands::SYNC
            {
                // Queue admission never implies delivery confirmation.
                env.insert("result".into(), json!("queued"));
                env.insert("deliveryConfirmed".into(), json!(false));
                env.insert("deliveryState".into(), json!("QUEUED"));
                env.insert("retryAllowed".into(), json!(false));
                env.insert("cancelAllowed".into(), json!(false));
                if let Some(job_id) = cached_data
                    .as_ref()
                    .and_then(|v| v.get("jobId").or_else(|| v.get("aggregateId")))
                    .and_then(Value::as_str)
                    .or(record.object_id.as_deref())
                {
                    env.insert("jobId".into(), json!(job_id));
                }
                if let Some(last) = super::edo::last_exchange_at(&state, &record.org_id) {
                    env.insert("lastExchangeAt".into(), json!(last));
                }
            } else if record.command_key == crate::routes::tax_returns::COMPILE_COMMAND {
                let is_refusal = cached_status == Some(422)
                    || cached_root
                        .as_ref()
                        .and_then(|v| v.get("code"))
                        .and_then(Value::as_str)
                        == Some("aifina.tax.ks_critical_refusal")
                    || matches!(
                        cached_data
                            .as_ref()
                            .and_then(|v| v.get("outcome"))
                            .and_then(Value::as_str),
                        Some("CriticalRefused" | "CRITICAL_REFUSED")
                    );
                if is_refusal {
                    env.insert("result".into(), json!("rejected_no_effect"));
                    env.insert("signingAllowed".into(), json!(false));
                    if let Some(root) = cached_root.as_ref() {
                        for field in ["code", "outcome", "controlProtocol", "aggregateId"] {
                            if let Some(val) = root.get(field)
                                && !val.is_null()
                            {
                                env.insert(field.into(), val.clone());
                            }
                        }
                    }
                } else {
                    env.insert("result".into(), json!("accepted"));
                    let outcome = cached_data
                        .as_ref()
                        .and_then(|v| v.get("outcome"))
                        .and_then(Value::as_str);
                    env.insert(
                        "signingAllowed".into(),
                        json!(matches!(
                            outcome,
                            Some("ReadyForSign" | "READY_FOR_SIGN" | "Replayed" | "REPLAYED")
                        )),
                    );
                    if let Some(res) = cached_data.as_ref() {
                        for field in [
                            "schemaVersion",
                            "origin",
                            "outcome",
                            "contentSha256",
                            "inputBundleSha256",
                            "boundCloseRunIds",
                            "baseSnapshotId",
                        ] {
                            if let Some(val) = res.get(field)
                                && !val.is_null()
                            {
                                env.insert(field.into(), val.clone());
                            }
                        }
                    }
                }
                env.insert("retryAllowed".into(), json!(false));
                env.insert("cancelAllowed".into(), json!(false));
            } else if record.command_key
                == aifina_store_pg::adapters::ru_tks::submission_orchestrator::SUBMIT
            {
                // Enqueue acceptance never implies operator receipt or final filing confirmation (J20/J21c).
                env.insert("result".into(), json!("queued"));
                env.insert("deliveryConfirmed".into(), json!(false));
                env.insert("operatorVerified".into(), json!(false));
                env.insert("retryAllowed".into(), json!(false));
                env.insert("cancelAllowed".into(), json!(false));
                if let Some(sub_id) = cached_data
                    .as_ref()
                    .and_then(|v| v.get("aggregateId"))
                    .and_then(Value::as_str)
                    .or(record.object_id.as_deref())
                {
                    env.insert("submissionId".into(), json!(sub_id));
                }
            } else {
                env.insert("result".into(), json!("accepted"));
            }
        }
        (None, false) => {
            env.insert("receiptId".into(), json!(null));
            env.insert("result".into(), json!("unknown_outcome"));
            env.insert("effects".into(), json!(0));
            env.insert("idempotencyReplayed".into(), json!(false));
            env.insert("cancelAllowed".into(), json!(false));
            env.insert("retryAllowed".into(), json!(false));
        }
    }

    if !compat.write_allowed {
        env.insert(
            "compatibility".into(),
            json!({
                "mode": compat.mode,
                "writeAllowed": compat.write_allowed,
                "readAllowed": compat.read_allowed,
                "actionPrompt": compat.action_prompt,
            }),
        );
    }

    env.insert(
        "notes".into(),
        json!(format!(
            "recordedClient={};commandKey={}",
            record.client_version, record.command_key
        )),
    );

    let replayed_header = if env.get("idempotencyReplayed").and_then(Value::as_bool) == Some(true) {
        "true"
    } else {
        "false"
    };
    match canonicalize_jcs_string(&Value::Object(env)) {
        Ok(raw) => {
            let parsed: Value = serde_json::from_str(&raw).unwrap_or(Value::Null);
            jcs_json_response(
                StatusCode::OK,
                &parsed,
                &[("X-Idempotency-Replayed", replayed_header.into())],
            )
        }
        Err(e) => jcs_problem_response(
            &ProblemDetails::from_code("aifina.core.jcs_failed", e.to_string())
                .with_status(500)
                .with_correlation_id(corr),
        ),
    }
}
