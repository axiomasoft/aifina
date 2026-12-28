//! Read-only federated HTTP routes consumed by FlexCRM Proxyma placements (`C66a`, `C67b`, `C69a`).
//!
//! All handlers are strictly read-only (`0` `CommandBus::dispatch` calls), enforce live
//! `policy_epoch` before and after async `SemanticQuery` execution, reject `wire_seam:{kid}`
//! bypasses via `middleware::authentication`, and emit RFC 8785 JCS JSON.
#![forbid(unsafe_code)]

use crate::{
    ApiState,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::jcs_json_response,
};
use axum::{
    Router,
    http::{HeaderMap, Method, StatusCode},
    response::Response,
    routing::{get, post},
};
use aifina_core::{ProblemDetails, TenantCtx};
use serde_json::json;
use std::sync::Arc;

#[path = "connection_status.rs"]
pub(crate) mod connection_status;
#[path = "counterparty_balance.rs"]
pub(crate) mod counterparty_balance;
#[path = "reconciliation.rs"]
pub(crate) mod reconciliation;
#[cfg(test)]
#[path = "test_support.rs"]
pub(crate) mod test_support;

/// Exact FlexCRM Proxyma SDUI endpoint for `aifina_counterparty_balance_widget` (`C66a`).
pub(crate) const COUNTERPARTY_BALANCE_PATH: &str = counterparty_balance::PATH;
/// Exact FlexCRM Proxyma read endpoint for `aifina_company_reconciliation_tab` (`C67b`).
pub(crate) const RECONCILIATION_COMPARE_PATH: &str = reconciliation::PATH;
/// Exact FlexCRM Proxyma read endpoint for `aifina_settings_panel` connection status (`C69a`).
pub(crate) const CONNECTION_STATUS_PATH: &str = connection_status::PATH;

/// Expected Proxyma profile header value when provided.
pub(crate) const EXPECTED_PROXYMA_PROFILE: &str = "aifina_mtls_sibling";

/// Returns `true` for the read-only federated `POST` routes that never mutate state
/// and do not accept `Idempotency-Key` command replays.
#[must_use]
pub(crate) fn is_read_only_federated_post(method: &Method, path: &str) -> bool {
    *method == Method::POST
        && matches!(
            path,
            COUNTERPARTY_BALANCE_PATH | RECONCILIATION_COMPARE_PATH
        )
}

pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            COUNTERPARTY_BALANCE_PATH,
            post(counterparty_balance::handler),
        )
        .route(
            RECONCILIATION_COMPARE_PATH,
            get(reconciliation::get_handler).post(reconciliation::handler),
        )
        .route(CONNECTION_STATUS_PATH, get(connection_status::handler))
}

pub(crate) fn permissions_version(ctx: &TenantCtx) -> String {
    format!("policy-epoch-{}", ctx.policy_epoch)
}

pub(crate) fn verify_live_policy_epoch(
    state: &ApiState,
    ctx: &TenantCtx,
) -> Result<(), (StatusCode, String, String, String)> {
    let live_epoch = state
        .explicit_policy_epoch(&ctx.org_id)
        .unwrap_or(ctx.policy_epoch);
    if ctx.policy_epoch != live_epoch {
        return Err((
            StatusCode::CONFLICT,
            "aifina.auth.policy_epoch_stale".to_owned(),
            "policy epoch changed; re-read from the parent entity".to_owned(),
            format!("policy-epoch-{live_epoch}"),
        ));
    }
    Ok(())
}

pub(crate) fn check_ability(
    state: &ApiState,
    ctx: &TenantCtx,
    ability: &str,
) -> Result<bool, ProblemDetails> {
    let now = current_epoch_secs(state);
    Ok(state
        .authz
        .evaluate_and_record_trace(ctx, ability, &Default::default(), now)?
        .1
        .is_none())
}

pub(crate) fn check_proxyma_profile(headers: &HeaderMap) -> Result<(), &'static str> {
    if let Some(raw) = headers.get("X-Proxyma-Profile") {
        let val = raw
            .to_str()
            .map_err(|_| "invalid X-Proxyma-Profile header encoding")?;
        if val != EXPECTED_PROXYMA_PROFILE {
            return Err("unsupported X-Proxyma-Profile header value");
        }
    }
    Ok(())
}

pub(crate) fn utc_rfc3339_secs(epoch_secs: i64) -> String {
    jiff::Timestamp::from_second(epoch_secs)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .strftime("%Y-%m-%dT%H:%M:%SZ")
        .to_string()
}

pub(crate) fn problem_response(
    status: StatusCode,
    code: &str,
    detail: &str,
    perm_version: &str,
    return_target: &str,
    stale_allowed: bool,
) -> Response {
    jcs_json_response(
        status,
        &json!({
            "status": status.as_u16(),
            "code": code,
            "detail": detail,
            "permissionsVersion": perm_version,
            "effectsCreated": 0,
            "returnTarget": return_target,
            "staleAllowed": stale_allowed,
        }),
        &[],
    )
}

pub(crate) fn require_ctx(pctx: &PipelineRequestContext) -> &TenantCtx {
    &pctx.tenant_ctx
}
