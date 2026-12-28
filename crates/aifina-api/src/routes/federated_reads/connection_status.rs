//! Read-only connection status diagnostics endpoint (`C69a`, `Z309`, `Z311`).
//!
//! Matches FlexCRM `AiFinaFederatedModule::evaluateApiStatusProbe` (`GET /federated/v1/connection/status`).
//! Clearly separates service unavailability (`503`), missing/inactive seat (`200` with `seat.status=missing`),
//! and access denial (`403`). Never emits secrets/requisites and never permits rebinding.

use super::{
    check_ability, check_proxyma_profile, permissions_version, require_ctx, utc_rfc3339_secs,
    verify_live_policy_epoch,
};
use crate::{
    ApiState,
    middleware::{PipelineRequestContext, current_epoch_secs},
    wire::jcs_json_response,
};
use aifina_ports::QueryRequest;
use axum::{
    extract::{Extension, Query, State},
    http::{HeaderMap, StatusCode},
    response::Response,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

pub(crate) const PATH: &str = "/federated/v1/connection/status";
pub(crate) const CONTRACT_VERSION: &str = "connection.status.v1";
pub(crate) const REQUIRED_ABILITY: &str = "lic.envelope.read";
pub(crate) const SEATS_VIEW: &str = "lic.seats.active";
pub(crate) const DIAGNOSTICS_VIEW: &str = "sibling.connection.status";
const ALLOWED_ACTION: &str = "check_connection";
const RETURN_TARGET: &str = "settings.accounting";
const FORBIDDEN_SECRET_KEYS: &[&str] = &[
    "token",
    "secret",
    "password",
    "private_key",
    "privatekey",
    "authorization",
    "grant_bearer",
    "bearer",
    "inn",
    "kpp",
    "ogrn",
    "iban",
    "bik",
    "account_number",
    "accountnumber",
];

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ConnectionStatusQuery {
    #[serde(default)]
    pub(crate) expected_org_id: Option<String>,
    #[serde(default)]
    pub(crate) installation_id: Option<String>,
    #[serde(default)]
    pub(crate) mapping_version: Option<String>,
    #[serde(default)]
    pub(crate) assignment_epoch: Option<u64>,
    #[serde(default)]
    pub(crate) action: Option<String>,
}

fn status_problem(
    status: StatusCode,
    code: &str,
    detail: &str,
    perm_version: &str,
    recovery_action: &str,
    reachable: bool,
) -> Response {
    jcs_json_response(
        status,
        &json!({
            "contract_version": CONTRACT_VERSION,
            "status": if status == StatusCode::SERVICE_UNAVAILABLE { "unavailable" } else { "error" },
            "reachable": reachable,
            "error_code": code,
            "code": code,
            "detail": detail,
            "verification_version": perm_version,
            "recovery_action": recovery_action,
            "read_only": true,
            "allows_rebind": false,
            "existing_pair_preserved": true,
            "effects_created": 0,
            "return_target": RETURN_TARGET,
        }),
        &[],
    )
}

fn contains_forbidden_key(val: &Value) -> bool {
    match val {
        Value::Object(map) => map.iter().any(|(k, v)| {
            let lower = k.to_ascii_lowercase();
            FORBIDDEN_SECRET_KEYS.iter().any(|f| lower == *f) || contains_forbidden_key(v)
        }),
        Value::Array(arr) => arr.iter().any(contains_forbidden_key),
        _ => false,
    }
}

/// Read-only diagnostics handler for the active pair, seat state, reachability, and `o4` warnings.
pub(crate) async fn handler(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    headers: HeaderMap,
    Query(q): Query<ConnectionStatusQuery>,
) -> Response {
    let ctx = require_ctx(&pctx);
    let perm_version = permissions_version(ctx);

    if let Err(msg) = check_proxyma_profile(&headers) {
        return status_problem(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.connection_invalid_profile",
            msg,
            &perm_version,
            "verify_o4_and_retry_diagnostics",
            true,
        );
    }

    if let Some(action) = q.action.as_deref()
        && action != ALLOWED_ACTION
    {
        return status_problem(
            StatusCode::FORBIDDEN,
            "aifina.connection_rebind_forbidden",
            "changing or rebinding the organization pair from connection diagnostics is forbidden",
            &perm_version,
            "verify_o4_and_retry_diagnostics",
            true,
        );
    }

    if let Some(expected_org) = q.expected_org_id.as_deref()
        && expected_org != ctx.org_id.as_str()
    {
        return status_problem(
            StatusCode::FORBIDDEN,
            "aifina.connection_org_mismatch",
            "expected_org_id does not match authenticated organization; existing pair preserved",
            &perm_version,
            "verify_o4_and_retry_diagnostics",
            true,
        );
    }

    if let Err((status, code, detail, live_ver)) = verify_live_policy_epoch(&state, ctx) {
        return status_problem(
            status,
            &code,
            &detail,
            &live_ver,
            "reload_after_admission",
            true,
        );
    }

    let can_read = match check_ability(&state, ctx, REQUIRED_ABILITY) {
        Ok(ok) => ok,
        Err(e) => {
            return status_problem(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                &e.code,
                &e.detail,
                &perm_version,
                "contact_admin",
                false,
            );
        }
    };
    if !can_read {
        return status_problem(
            StatusCode::FORBIDDEN,
            "aifina.connection_status_access_denied",
            "licensing diagnostic read permission (lic.envelope.read) is required",
            &perm_version,
            "contact_admin",
            true,
        );
    }

    let mut warnings: Vec<&'static str> = Vec::new();

    // 1. Read seat status through existing `lic.seats.active` SemanticQuery (no bearer material).
    let seats_page = match state
        .semantic_query
        .execute(
            ctx,
            QueryRequest {
                view_key: SEATS_VIEW.to_owned(),
                filters: json!({}),
                cursor: None,
                limit: 1,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(e) if e.status == 503 => {
            return status_problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "licensing_unavailable",
                "licensing status service is unavailable; distinct from missing seat or denied access",
                &perm_version,
                "verify_o4_and_retry_diagnostics",
                false,
            );
        }
        Err(e) if e.status == 403 => {
            return status_problem(
                StatusCode::FORBIDDEN,
                "aifina.connection_status_access_denied",
                &e.detail,
                &perm_version,
                "contact_admin",
                true,
            );
        }
        Err(e) => {
            return status_problem(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                &e.code,
                &e.detail,
                &perm_version,
                "verify_o4_and_retry_diagnostics",
                false,
            );
        }
    };

    let seat_summary = match &seats_page.data {
        Value::Array(arr) if arr.is_empty() => {
            warnings.push("seat_missing");
            json!({
                "status": "missing",
                "active_count": 0,
            })
        }
        Value::Array(arr) => {
            let active_count = arr.len();
            let first = &arr[0];
            let lease_status = first
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("active");
            if lease_status != "active" && lease_status != "ACTIVE" {
                warnings.push("seat_inactive");
            }
            json!({
                "status": lease_status.to_ascii_lowercase(),
                "active_count": active_count,
                "lease_id": first.get("leaseId").or_else(|| first.get("lease_id")).cloned().unwrap_or(Value::Null),
            })
        }
        Value::Object(obj) => {
            let status_s = obj
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("missing");
            if status_s == "missing" {
                warnings.push("seat_missing");
            } else if status_s != "active" {
                warnings.push("seat_inactive");
            }
            json!({
                "status": status_s,
                "active_count": obj.get("activeCount").or_else(|| obj.get("active_count")).and_then(Value::as_u64).unwrap_or(0),
            })
        }
        _ => {
            warnings.push("seat_missing");
            json!({ "status": "missing", "active_count": 0 })
        }
    };

    // 2. Read sibling connection diagnostics (`m3`, `o4`, last reconciliation position).
    let diag_page = match state
        .semantic_query
        .execute(
            ctx,
            QueryRequest {
                view_key: DIAGNOSTICS_VIEW.to_owned(),
                filters: json!({
                    "installationId": q.installation_id,
                    "mappingVersion": q.mapping_version,
                    "assignmentEpoch": q.assignment_epoch,
                }),
                cursor: None,
                limit: 1,
            },
        )
        .await
    {
        Ok(p) => p,
        Err(e) if e.status == 503 => {
            return status_problem(
                StatusCode::SERVICE_UNAVAILABLE,
                "api_unavailable",
                "connection diagnostics service is unavailable; distinct from missing seat or denied access",
                &perm_version,
                "verify_o4_and_retry_diagnostics",
                false,
            );
        }
        Err(e) if e.status == 403 => {
            return status_problem(
                StatusCode::FORBIDDEN,
                "aifina.connection_status_access_denied",
                &e.detail,
                &perm_version,
                "contact_admin",
                true,
            );
        }
        Err(e) => {
            return status_problem(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::SERVICE_UNAVAILABLE),
                &e.code,
                &e.detail,
                &perm_version,
                "verify_o4_and_retry_diagnostics",
                true,
            );
        }
    };

    // Post-flight revocation check before emitting diagnostics (Z311).
    if let Err((status, code, detail, live_ver)) = verify_live_policy_epoch(&state, ctx) {
        return status_problem(
            status,
            &code,
            &detail,
            &live_ver,
            "reload_after_admission",
            true,
        );
    }
    if !check_ability(&state, ctx, REQUIRED_ABILITY).unwrap_or(false) {
        return status_problem(
            StatusCode::FORBIDDEN,
            "aifina.connection_status_access_denied",
            "licensing diagnostic permission was revoked while awaiting response",
            &perm_version,
            "contact_admin",
            true,
        );
    }

    let diag_obj = diag_page.data.as_object();
    if let Some(obj) = diag_obj
        && let Some(row_org) = obj.get("org_id").and_then(Value::as_str)
        && row_org != ctx.org_id.as_str()
    {
        return status_problem(
            StatusCode::CONFLICT,
            "aifina.connection_pair_mismatch",
            "diagnostic pair belongs to a different organization",
            &perm_version,
            "verify_o4_and_retry_diagnostics",
            true,
        );
    }
    if let Some(obj) = diag_obj
        && let Some(want_m) = q.mapping_version.as_deref()
        && let Some(got_m) = obj.get("mapping_version").and_then(Value::as_str)
        && got_m != want_m
    {
        return status_problem(
            StatusCode::CONFLICT,
            "aifina.connection_pair_mismatch",
            "mapping_version mismatch; existing pair preserved",
            &perm_version,
            "verify_o4_and_retry_diagnostics",
            true,
        );
    }

    let has_unknown_o4 = diag_obj
        .and_then(|o| o.get("has_unknown_o4"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let unfinished_intent_count = diag_obj
        .and_then(|o| o.get("unfinished_intent_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    if has_unknown_o4 {
        warnings.push("unfinished_intent_o4_unknown");
    } else if unfinished_intent_count > 0 {
        warnings.push("unfinished_intent_present");
    }

    let observed_at = utc_rfc3339_secs(current_epoch_secs(&state));
    let payload = json!({
        "contract_version": CONTRACT_VERSION,
        "status": "reachable",
        "reachable": true,
        "observed_at": observed_at,
        "org_id": ctx.org_id.as_str(),
        "installation_id": diag_obj.and_then(|o| o.get("installation_id")).cloned().or_else(|| q.installation_id.map(Value::String)).unwrap_or(Value::Null),
        "mapping_version": diag_obj.and_then(|o| o.get("mapping_version")).cloned().or_else(|| q.mapping_version.map(Value::String)).unwrap_or(Value::Null),
        "assignment_epoch": diag_obj.and_then(|o| o.get("assignment_epoch")).cloned().or_else(|| q.assignment_epoch.map(Value::from)).unwrap_or(Value::Null),
        "last_reconciliation_position": diag_obj.and_then(|o| o.get("last_reconciliation_position")).cloned().unwrap_or(Value::Null),
        "error_code": Value::Null,
        "verification_version": perm_version,
        "seat": seat_summary,
        "has_unknown_o4": has_unknown_o4,
        "unfinished_intent_count": unfinished_intent_count,
        "q4_verified": diag_obj.and_then(|o| o.get("q4_verified")).and_then(Value::as_bool).unwrap_or(false),
        "warnings": warnings,
        "read_only": true,
        "allows_rebind": false,
        "existing_pair_preserved": true,
        "effects_created": 0,
        "return_target": RETURN_TARGET,
    });

    if contains_forbidden_key(&payload) {
        return status_problem(
            StatusCode::INTERNAL_SERVER_ERROR,
            "aifina.connection_status_payload_unsafe",
            "diagnostic response blocked by secret/requisite guard",
            &perm_version,
            "contact_admin",
            true,
        );
    }

    jcs_json_response(StatusCode::OK, &payload, &[])
}

#[cfg(test)]
#[path = "connection_status_tests.rs"]
mod tests;
