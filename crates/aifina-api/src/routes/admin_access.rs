//! Scoped administrative read endpoints for roles and audit logs (`L75-02`, `Z241`).
//! Strictly separates organization-level (`org_admin`) and installation-level (`instance_admin`)
//! views, emits zero financial fields, and fails closed on expired/revoked assignments.

use std::sync::Arc;

use aifina_authz::PersonaId;
use aifina_core::ProblemDetails;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Query, State};
use axum::http::{Response, StatusCode};
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, jcs_problem_response};

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ScopeQuery {
    #[serde(default)]
    scope: Option<String>,
}

fn denied(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail)
        .with_status(403)
        .with_retryable(false)
}

pub(crate) fn permits_live(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    ability: &str,
    now: i64,
) -> bool {
    state
        .authz
        .evaluate_and_record_trace(ctx, ability, &Default::default(), now)
        .is_ok_and(|(_, denial)| denial.is_none())
}

fn resolve_admin_scope(
    state: &ApiState,
    ctx: &aifina_core::TenantCtx,
    requested_scope: Option<&str>,
    now: i64,
) -> Result<(PersonaId, bool, String), ProblemDetails> {
    let persona = PersonaId::for_navigation(&ctx.active_role_id)
        .ok_or_else(|| denied("Unsupported persona for administrative read"))?;
    let snap = state
        .authz
        .compile_snapshot_for_ctx(ctx, now)
        .map_err(|_| denied("Active assignment expired or revoked"))?;
    if !matches!(persona, PersonaId::OrgAdmin | PersonaId::InstanceAdmin) {
        return Err(denied("Administrative persona required"));
    }
    let instance_scope = persona == PersonaId::InstanceAdmin;
    let actual_scope = if instance_scope { "instance" } else { "org" };
    if let Some(req_scope) = requested_scope.map(str::trim).filter(|s| !s.is_empty())
        && req_scope != actual_scope
    {
        return Err(denied("Requested scope does not match active admin role"));
    }
    Ok((persona, instance_scope, format!("p{}", snap.rules_version)))
}

async fn handle_list_roles(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(query): Query<ScopeQuery>,
) -> Response<Body> {
    let ctx = &pctx.tenant_ctx;
    let now = current_epoch_secs(&state);
    let (_persona, instance_scope, permissions_version) =
        match resolve_admin_scope(&state, ctx, query.scope.as_deref(), now) {
            Ok(v) => v,
            Err(p) => return jcs_problem_response(&p),
        };
    if !permits_live(&state, ctx, "authz.role.read", now) {
        return jcs_problem_response(&denied("Missing authz.role.read ability"));
    }
    let can_grant = permits_live(&state, ctx, "authz.role.grant", now);
    let can_clone_edit = permits_live(&state, ctx, "authz.role.clone_edit", now);
    let payload = state.authz.with_lock(|s| {
        let roles: Vec<Value> = s
            .registry
            .list_roles_for_scope(&ctx.org_id, instance_scope)
            .into_iter()
            .map(|r| {
                json!({
                    "id": r.id,
                    "key": r.key,
                    "kind": r.kind,
                    "title": r.title,
                    "persona": r.default_persona.as_str(),
                    "abilityCount": r.abilities.len(),
                })
            })
            .collect();
        let assignments: Vec<Value> = s
            .registry
            .list_assignments_for_scope(&ctx.org_id, instance_scope)
            .into_iter()
            .map(|a| {
                let active = a.valid_from_secs <= now && a.valid_to_secs.is_none_or(|t| t > now);
                json!({
                    "id": a.id,
                    "userId": a.user_id,
                    "roleId": a.role_id,
                    "validFromSecs": a.valid_from_secs,
                    "validToSecs": a.valid_to_secs,
                    "active": active,
                    "scopeKind": if instance_scope { "instance" } else { "org" },
                })
            })
            .collect();
        Ok(json!({
            "scopeKind": if instance_scope { "instance" } else { "org" },
            "orgId": if instance_scope { Value::Null } else { json!(ctx.org_id.as_str()) },
            "permissionsVersion": permissions_version,
            "roleCount": roles.len(),
            "assignmentCount": assignments.len(),
            "canGrantRole": can_grant,
            "canCloneEdit": can_clone_edit,
            "financialData": false,
            "roles": roles,
            "assignments": assignments,
        }))
    });
    match payload {
        Ok(v) => jcs_json_response(
            StatusCode::OK,
            &v,
            &[("cache-control", "private, no-store".to_owned())],
        ),
        Err(p) => jcs_problem_response(&p),
    }
}

async fn handle_list_audit(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(query): Query<ScopeQuery>,
) -> Response<Body> {
    let ctx = &pctx.tenant_ctx;
    let now = current_epoch_secs(&state);
    let (_persona, instance_scope, permissions_version) =
        match resolve_admin_scope(&state, ctx, query.scope.as_deref(), now) {
            Ok(v) => v,
            Err(p) => return jcs_problem_response(&p),
        };
    if !permits_live(&state, ctx, "authz.role.read", now) {
        return jcs_problem_response(&denied("Missing authz.role.read ability"));
    }
    let payload = state.authz.with_lock(|s| {
        let mut entries: Vec<Value> = s
            .sod_audit_log
            .iter()
            .filter(|e| e.org_id == ctx.org_id)
            .filter(|e| {
                if instance_scope {
                    e.principal_id == ctx.actor_id.as_str()
                } else {
                    true
                }
            })
            .map(|e| {
                json!({
                    "kind": "sod",
                    "action": e.action,
                    "severity": e.severity,
                    "ruleCode": e.rule_code,
                    "objectId": e.object_id,
                    "principalId": e.principal_id,
                })
            })
            .collect();
        for r in s
            .read_audit_log
            .iter()
            .filter(|r| r.org_id == ctx.org_id)
            .filter(|r| !instance_scope || r.user_id == ctx.actor_id.as_str())
        {
            entries.push(json!({
                "kind": "read",
                "resourceType": r.resource_type,
                "resourceId": r.resource_id,
                "actorId": r.user_id,
            }));
        }
        Ok(json!({
            "scopeKind": if instance_scope { "instance" } else { "org" },
            "orgId": if instance_scope { Value::Null } else { json!(ctx.org_id.as_str()) },
            "permissionsVersion": permissions_version,
            "count": entries.len(),
            "financialData": false,
            "entries": entries,
        }))
    });
    match payload {
        Ok(v) => jcs_json_response(
            StatusCode::OK,
            &v,
            &[("cache-control", "private, no-store".to_owned())],
        ),
        Err(p) => jcs_problem_response(&p),
    }
}

/// Mounts read-only administrative routes for roles and audit logs.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/roles", get(handle_list_roles))
        .route("/api/v1/audit", get(handle_list_audit))
}
