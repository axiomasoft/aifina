//! Explicit versioned (`v2`) HTTP routes for interactive bank statement import attempts
//! and post-drop recovery (B33b / B21).

use super::super::{bank_connections::enqueue, personas::execute_query_view};
use crate::{
    middleware::PipelineRequestContext,
    router::{ApiState, dispatch_idempotent_command},
    wire::{jcs_json_response, jcs_problem_response},
};
use aifina_core::{PaymentId, ProblemDetails};
use aifina_treasury::{
    adapters::bank::{command_ability, query_ability},
    statement_import::{
        ACCEPT_COMMAND, ClientChannel, INTERACTIVE_IMPORT_VERSION, ImportContractPolicy,
        LEGACY_IMPORT_COMMAND, LOOKUP_BY_INTENT_QUERY, READ_ATTEMPT_QUERY, READ_RECEIPT_QUERY,
        REQUEST_SYNC_COMMAND, STAGE_FILE_COMMAND, UNPROCESSED_REPORT_QUERY,
    },
};
use axum::{
    Router,
    extract::{Extension, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use utoipa::ToSchema;

pub(crate) const CAPABILITIES: &str = "/api/v2/bank/statements/capabilities";
pub(crate) const STAGE_FILE: &str = "/api/v2/bank/statements/attempts/stage-file";
pub(crate) const SYNC: &str = "/api/v2/bank/connections/{conn_id}/statements/attempts/sync";
pub(crate) const ACCEPT: &str = "/api/v2/bank/statements/attempts/{intent_key}/accept";
pub(crate) const BY_INTENT: &str = "/api/v2/bank/statements/attempts/by-intent/{intent_key}";
pub(crate) const RECEIPT: &str = "/api/v2/bank/statements/attempts/{intent_key}/receipt";
pub(crate) const ATTEMPT: &str = "/api/v2/bank/statements/attempts/{intent_key}";
pub(crate) const UNPROCESSED: &str = "/api/v2/bank/statements/attempts/{intent_key}/unprocessed";

tokio::task_local! {
    /// Optional task-scoped policy enabling rollback verification without restarting the API.
    pub static IMPORT_POLICY: ImportContractPolicy;
}

fn active_policy() -> ImportContractPolicy {
    IMPORT_POLICY
        .try_with(Clone::clone)
        .unwrap_or_else(|_| ImportContractPolicy::v2_enabled())
}

/// Public OpenAPI 3.1 response describing negotiated v2 import capabilities.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankImportCapabilitiesDto {
    /// Running `aifina-api` crate version.
    pub core_version: String,
    /// Transport channel (`"WEB_OPEN_API"`).
    pub channel: String,
    /// Primary interactive import contract version.
    pub contract_version: String,
    /// Versions currently announced for new network writes.
    pub announced_versions: Vec<String>,
    /// Last confirmed contract version before any rollback.
    pub last_confirmed_version: Option<String>,
    /// Whether the background bank sync worker runtime is configured.
    pub bank_worker_available: bool,
    /// Guaranteed `false`: v2 routes never fall back implicitly to legacy immediate import.
    pub fallback_to_legacy: bool,
    /// Legacy immediate import key preserved strictly for explicit `/api/v1` callers.
    pub legacy_import_command: String,
    /// Availability status for versioned write commands.
    pub commands: Value,
    /// Availability status for versioned read/recovery queries.
    pub queries: Value,
}

/// Public OpenAPI 3.1 response returned with HTTP `202 Accepted` on queued sync.
/// Distinct from a confirmed movement receipt.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankQueuedAttemptDto {
    /// Job status (`"QUEUED"`).
    pub status: String,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VersionQuery {
    contract_version: Option<String>,
}

/// Split RBAC ability mapping for versioned bank statement attempt endpoints.
pub(crate) fn ability(method: &str, path: &str) -> Option<&'static str> {
    match (method, path) {
        ("GET", CAPABILITIES | BY_INTENT | RECEIPT | ATTEMPT | UNPROCESSED) => {
            Some("bank.statement.read")
        }
        ("POST", STAGE_FILE | SYNC) => Some("bank.statement.import_match"),
        ("POST", ACCEPT) => Some("bank.statement.post"),
        _ => None,
    }
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(CAPABILITIES, get(capabilities))
        .route(STAGE_FILE, post(stage_file))
        .route(SYNC, post(sync))
        .route(ACCEPT, post(accept))
        .route(BY_INTENT, get(by_intent))
        .route(RECEIPT, get(receipt))
        .route(ATTEMPT, get(attempt))
        .route(UNPROCESSED, get(unprocessed))
}

fn negotiate_body_version(body: &Value, is_write: bool) -> Result<String, ProblemDetails> {
    let requested = match body.get("contractVersion") {
        None => INTERACTIVE_IMPORT_VERSION,
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            return Err(ProblemDetails::from_code(
                "aifina.bank.unsupported_import_version",
                "contractVersion must be a string; fallbackToLegacy=false",
            )
            .with_status(426));
        }
    };
    active_policy().negotiate(ClientChannel::WebOpenApi, requested, is_write)?;
    Ok(requested.to_owned())
}

fn negotiate_query_version(q: &VersionQuery) -> Result<String, ProblemDetails> {
    let requested = q
        .contract_version
        .as_deref()
        .unwrap_or(INTERACTIVE_IMPORT_VERSION);
    active_policy().negotiate(ClientChannel::WebOpenApi, requested, false)?;
    Ok(requested.to_owned())
}

fn bind_path_str(
    ctx: &mut PipelineRequestContext,
    key: &str,
    value: String,
) -> Result<(), ProblemDetails> {
    if value.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            format!("{key} must not be empty"),
        )
        .with_status(422));
    }
    if ctx.parsed_body.is_null() {
        ctx.parsed_body = json!({});
    }
    let body = ctx.parsed_body.as_object_mut().ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "expected bank command object",
        )
        .with_status(422)
    })?;
    if body.insert(key.into(), json!(value)).is_some() {
        return Err(ProblemDetails::from_code(
            "aifina.validation.invalid_payload",
            "bank resource ID supplied twice",
        )
        .with_status(422));
    }
    Ok(())
}

#[utoipa::path(
    get,
    path = "/api/v2/bank/statements/capabilities",
    tag = "bank",
    responses((status = 200, description = "Versioned bank statement import capabilities", body = BankImportCapabilitiesDto))
)]
pub(crate) async fn capabilities(
    State(state): State<Arc<ApiState>>,
    Extension(_ctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    let policy = active_policy();
    let worker_available = state.bank.is_some();
    let v2_announced = policy
        .announced_versions
        .iter()
        .any(|v| v == INTERACTIVE_IMPORT_VERSION);
    let cmd = |key: &str, route_ability: &str, needs_worker: bool| {
        let available = v2_announced && (!needs_worker || worker_available);
        let reason = if !v2_announced {
            Some("version_disabled_by_rollback")
        } else if needs_worker && !worker_available {
            Some("bank_worker_unavailable")
        } else {
            None
        };
        json!({
            "ability": route_ability,
            "domainAbility": command_ability(key),
            "available": available,
            "requiresBankWorker": needs_worker,
            "unavailableReason": reason,
        })
    };
    let qry = |key: &str| {
        json!({
            "ability": query_ability(key),
            "available": true,
            "readOnlyHistorical": !v2_announced,
        })
    };
    jcs_json_response(
        StatusCode::OK,
        &BankImportCapabilitiesDto {
            core_version: env!("CARGO_PKG_VERSION").to_owned(),
            channel: "WEB_OPEN_API".to_owned(),
            contract_version: INTERACTIVE_IMPORT_VERSION.to_owned(),
            announced_versions: policy.announced_versions,
            last_confirmed_version: policy.last_confirmed_version,
            bank_worker_available: worker_available,
            fallback_to_legacy: false,
            legacy_import_command: LEGACY_IMPORT_COMMAND.to_owned(),
            commands: json!({
                (STAGE_FILE_COMMAND): cmd(STAGE_FILE_COMMAND, "bank.statement.import_match", false),
                (REQUEST_SYNC_COMMAND): cmd(REQUEST_SYNC_COMMAND, "bank.statement.import_match", true),
                (ACCEPT_COMMAND): cmd(ACCEPT_COMMAND, "bank.statement.post", false),
            }),
            queries: json!({
                (READ_ATTEMPT_QUERY): qry(READ_ATTEMPT_QUERY),
                (LOOKUP_BY_INTENT_QUERY): qry(LOOKUP_BY_INTENT_QUERY),
                (UNPROCESSED_REPORT_QUERY): qry(UNPROCESSED_REPORT_QUERY),
                (READ_RECEIPT_QUERY): qry(READ_RECEIPT_QUERY),
            }),
        },
        &[],
    )
}

#[utoipa::path(
    post,
    path = "/api/v2/bank/statements/attempts/stage-file",
    tag = "bank",
    request_body(content = Object, description = "Versioned statement file preview request"),
    params(("Idempotency-Key" = String, Header)),
    responses((status = 200, description = "Zero-write classified preview attempt"))
)]
pub(crate) async fn stage_file(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = negotiate_body_version(&ctx.parsed_body, true) {
        return jcs_problem_response(&e);
    }
    dispatch_idempotent_command(
        state,
        ctx,
        STAGE_FILE_COMMAND,
        StatusCode::OK,
        |_| json!({}),
    )
    .await
}

#[utoipa::path(
    post,
    path = "/api/v2/bank/connections/{conn_id}/statements/attempts/sync",
    tag = "bank",
    request_body(content = Object, description = "account20, inclusive period, and optional contractVersion"),
    params(("conn_id" = String, Path), ("Idempotency-Key" = String, Header)),
    responses((status = 202, description = "Review-mode statement pull queued (distinct from confirmation)", body = BankQueuedAttemptDto))
)]
pub(crate) async fn sync(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(id): Path<PaymentId>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = negotiate_body_version(&ctx.parsed_body, true) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = super::bind_path(&mut ctx, "connectionId", id) {
        return jcs_problem_response(&e);
    }
    enqueue(state, ctx, REQUEST_SYNC_COMMAND).await
}

#[utoipa::path(
    post,
    path = "/api/v2/bank/statements/attempts/{intent_key}/accept",
    tag = "bank",
    request_body(content = Object, description = "Atomic single-account selection acceptance payload"),
    params(("intent_key" = String, Path), ("Idempotency-Key" = String, Header)),
    responses((status = 200, description = "Durable acceptance receipt bound to preview version"))
)]
pub(crate) async fn accept(
    State(state): State<Arc<ApiState>>,
    Extension(mut ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = negotiate_body_version(&ctx.parsed_body, true) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = bind_path_str(&mut ctx, "intentKey", intent_key) {
        return jcs_problem_response(&e);
    }
    dispatch_idempotent_command(state, ctx, ACCEPT_COMMAND, StatusCode::OK, |_| json!({})).await
}

#[utoipa::path(
    get,
    path = "/api/v2/bank/statements/attempts/by-intent/{intent_key}",
    tag = "bank",
    params(("intent_key" = String, Path), ("contractVersion" = Option<String>, Query)),
    responses((status = 200, description = "Scoped attempt status recovered by intent key"))
)]
pub(crate) async fn by_intent(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
    Query(q): Query<VersionQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = negotiate_query_version(&q) {
        return jcs_problem_response(&e);
    }
    execute_query_view(
        state,
        ctx,
        LOOKUP_BY_INTENT_QUERY,
        json!({ "intentKey": intent_key }),
    )
    .await
}

#[utoipa::path(
    get,
    path = "/api/v2/bank/statements/attempts/{intent_key}/receipt",
    tag = "bank",
    params(("intent_key" = String, Path), ("contractVersion" = Option<String>, Query)),
    responses((status = 200, description = "Durable acceptance receipt by intent key"))
)]
pub(crate) async fn receipt(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
    Query(q): Query<VersionQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    let version = match negotiate_query_version(&q) {
        Ok(v) => v,
        Err(e) => return jcs_problem_response(&e),
    };
    execute_query_view(
        state,
        ctx,
        READ_RECEIPT_QUERY,
        json!({ "intentKey": intent_key, "contractVersion": version }),
    )
    .await
}

#[utoipa::path(
    get,
    path = "/api/v2/bank/statements/attempts/{intent_key}",
    tag = "bank",
    params(("intent_key" = String, Path), ("contractVersion" = Option<String>, Query)),
    responses((status = 200, description = "Attempt snapshot projection by intent key"))
)]
pub(crate) async fn attempt(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
    Query(q): Query<VersionQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = negotiate_query_version(&q) {
        return jcs_problem_response(&e);
    }
    execute_query_view(
        state,
        ctx,
        READ_ATTEMPT_QUERY,
        json!({ "intentKey": intent_key }),
    )
    .await
}

#[utoipa::path(
    get,
    path = "/api/v2/bank/statements/attempts/{intent_key}/unprocessed",
    tag = "bank",
    params(("intent_key" = String, Path), ("contractVersion" = Option<String>, Query)),
    responses((status = 200, description = "Permitted unprocessed lines report"))
)]
pub(crate) async fn unprocessed(
    State(state): State<Arc<ApiState>>,
    Extension(ctx): Extension<PipelineRequestContext>,
    Path(intent_key): Path<String>,
    Query(q): Query<VersionQuery>,
    headers: HeaderMap,
) -> Response {
    if let Err(e) = super::super::action_results::verify_origin_if_present(&headers) {
        return jcs_problem_response(&e);
    }
    if let Err(e) = negotiate_query_version(&q) {
        return jcs_problem_response(&e);
    }
    execute_query_view(
        state,
        ctx,
        UNPROCESSED_REPORT_QUERY,
        json!({ "intentKey": intent_key }),
    )
    .await
}

#[cfg(test)]
#[path = "attempts_tests.rs"]
mod tests;
