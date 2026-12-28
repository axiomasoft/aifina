//! Organization full-archive HTTP export routes (`/api/v1/org/archive/exports/*`, `I36a`, Z94).
//!
//! Strictly separated from filtered report exports (`/api/v1/reports/export/*`).
//! Re-checks caller identity, live organization match, `org.archive.full_export` role/grant,
//! `visible_direction_ids == "*"`, `policy_epoch`/`staff_epoch`, E60 post-termination authorization,
//! expiry, and revocation BEFORE reading task status OR streaming any archive part.
//!
//! Security guarantees:
//! - Zero link/query-string token inheritance (`?token=`, `?ref=`, `?grant=`, `?auth=`, `?sig=`).
//! - Zero partner-staff delegated session inheritance.
//! - Zero activation of sales or write access during post-termination archive export.
//! - Content-free audit trail (`audit_events`) retained for owner even after closing/revoking.

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, State};
use axum::http::{StatusCode, Uri, header};
use axum::response::Response;
use axum::routing::{get, post};
use bytes::Bytes;
use aifina_docs::archive::org_archive_v1::{FULL_EXPORT_CAPABILITY, ORG_ARCHIVE_SCHEMA_VERSION};
use aifina_core::{ActorKind, OrgId, canonicalize_jcs_bytes};
use aifina_ports::EntitlementMode;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::ApiState;
use crate::wire::{jcs_json_response, parse_json_body_strict};

#[cfg(test)]
#[path = "org_archive_tests.rs"]
mod tests;

const FORBIDDEN_QUERY_PARAMS: &[&str] = &["token", "ref", "grant", "auth", "sig", "key"];

/// Immutable last confirmed operation snapshot attached to every export task and error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ExportLastConfirmedOp {
    /// Operation/command identifier.
    pub op_id: String,
    /// Monotonic position at snapshot capture time.
    pub position: u64,
}

/// Content-free audit entry recording every archive export decision without payload bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArchiveAuditEvent {
    /// Export task identifier.
    pub export_id: String,
    /// Owning organization identifier.
    pub org_id: String,
    /// Actor who performed the attempt.
    pub actor_id: String,
    /// Active role at the moment of the attempt.
    pub role_id: String,
    /// Action (`create`, `status`, `part`, `revoke`, `reauthorize`, `close`, `history`).
    pub action: String,
    /// Optional 0-based part index for part downloads.
    pub part_index: Option<usize>,
    /// Outcome (`allowed` or `denied`).
    pub outcome: String,
    /// Stable reason or problem code.
    pub reason_code: String,
    /// Grant version active or attempted.
    pub grant_version: u64,
    /// Unix epoch seconds UTC.
    pub at_utc: u64,
    /// Immutable bundle version.
    pub bundle_version: String,
    /// Last confirmed operation at snapshot time.
    pub last_confirmed_op: ExportLastConfirmedOp,
}

/// Immutable archive export task bound to org, capability, bundle version, grant version, and TTL.
#[derive(Debug, Clone)]
pub(crate) struct ArchiveExportTask {
    /// Export task ID (`exp_...`).
    pub export_id: String,
    /// Single owning organization ID.
    pub org_id: String,
    /// Canonical SHA-256 hex of creation request parameters.
    pub content_digest_hex: String,
    /// Immutable schema/bundle version (`aifina.org_archive.v1`).
    pub bundle_version: String,
    /// Pinned consistent snapshot position.
    pub snapshot_position: u64,
    /// Canonical BLAKE3 digest of the manifest bytes.
    pub manifest_blake3_hex: String,
    /// Last confirmed operation at snapshot capture time.
    pub last_confirmed_op: ExportLastConfirmedOp,
    /// Hard download window expiry UTC epoch seconds.
    pub expires_at_utc: u64,
    /// Optional separate E60 post-termination archive authorization reference.
    pub post_termination_auth_ref: Option<String>,
    /// Monotonic grant version incremented on every owner reauthorization.
    pub active_grant_version: u64,
    /// Actor currently authorized to read this export.
    pub granted_to_actor_id: String,
    /// Exact role currently authorized to read this export.
    pub granted_to_role_id: String,
    /// Minimum live `policy_epoch` captured when grant was issued/reauthorized.
    pub bound_policy_epoch: u64,
    /// Whether the current grant is active (set `false` on revoke or close).
    pub grant_active: bool,
    /// Permanent rollback/owner close flag (stops all old links forever).
    pub closed: bool,
    /// Immutable chunked archive parts (never mutated after creation).
    pub parts: Vec<Vec<u8>>,
}

/// In-memory coordination store for org archive export tasks and content-free audit trail.
#[derive(Debug, Default)]
pub(crate) struct OrgArchiveService {
    inner: Mutex<OrgArchiveServiceInner>,
}

#[derive(Debug, Default)]
struct OrgArchiveServiceInner {
    tasks: HashMap<String, ArchiveExportTask>,
    idempotency: HashMap<(String, String), String>,
    audit: BTreeMap<String, Vec<ArchiveAuditEvent>>,
    seq: u64,
}

impl OrgArchiveService {
    /// Revokes the active grant on an export task without destroying its history or bytes.
    pub(crate) fn revoke_export_grant(
        &self,
        export_id: &str,
        by_actor_id: &str,
        by_role_id: &str,
        at_utc: u64,
    ) -> bool {
        let Ok(mut g) = self.inner.lock() else {
            return false;
        };
        let Some(task) = g.tasks.get_mut(export_id) else {
            return false;
        };
        task.grant_active = false;
        let eid = task.export_id.clone();
        let event = ArchiveAuditEvent {
            export_id: eid.clone(),
            org_id: task.org_id.clone(),
            actor_id: by_actor_id.to_owned(),
            role_id: by_role_id.to_owned(),
            action: "revoke".to_owned(),
            part_index: None,
            outcome: "allowed".to_owned(),
            reason_code: "aifina.archive.grant_revoked".to_owned(),
            grant_version: task.active_grant_version,
            at_utc,
            bundle_version: task.bundle_version.clone(),
            last_confirmed_op: task.last_confirmed_op.clone(),
        };
        g.audit.entry(eid).or_default().push(event);
        true
    }

    /// Reads the content-free audit trail for an export task.
    #[must_use]
    pub(crate) fn audit_log(&self, export_id: &str) -> Vec<ArchiveAuditEvent> {
        self.inner
            .lock()
            .ok()
            .and_then(|g| g.audit.get(export_id).cloned())
            .unwrap_or_default()
    }

    fn record_audit(&self, event: ArchiveAuditEvent) {
        if let Ok(mut g) = self.inner.lock() {
            g.audit
                .entry(event.export_id.clone())
                .or_default()
                .push(event);
        }
    }
}

/// Mounts `/api/v1/org/archive/exports/*` routes cleanly separated from report exports.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/org/archive/exports", post(handle_create_export))
        .route(
            "/api/v1/org/archive/exports/{exportId}",
            get(handle_get_status),
        )
        .route(
            "/api/v1/org/archive/exports/{exportId}/parts/{partIndex}",
            get(handle_get_part),
        )
        .route(
            "/api/v1/org/archive/exports/{exportId}/revoke",
            post(handle_revoke),
        )
        .route(
            "/api/v1/org/archive/exports/{exportId}/reauthorize",
            post(handle_reauthorize),
        )
        .route(
            "/api/v1/org/archive/exports/{exportId}/close",
            post(handle_close),
        )
        .route(
            "/api/v1/org/archive/exports/{exportId}/history",
            get(handle_history),
        )
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CreateExportBody {
    idempotency_key: String,
    snapshot_position: u64,
    ttl_secs: Option<u64>,
    post_termination_auth_ref: Option<String>,
    manifest_blake3_hex: Option<String>,
    last_confirmed_op_id: Option<String>,
    parts_base64: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReauthorizeBody {
    granted_to_actor_id: String,
    granted_to_role_id: String,
    post_termination_auth_ref: Option<String>,
}

fn is_owner_role(role: &str) -> bool {
    matches!(role, "owner" | "builtin.owner" | "org_owner")
}

fn is_full_export_role(role: &str) -> bool {
    is_owner_role(role) || matches!(role, "archive_exporter" | "builtin.archive_exporter")
}

fn is_terminated(state: &ApiState, org_id: &OrgId) -> bool {
    !matches!(
        state.entitlement_mode_for(org_id),
        EntitlementMode::Active | EntitlementMode::GraceFull
    )
}

fn reject_query_inheritance(uri: &Uri) -> Result<(), (StatusCode, &'static str, &'static str)> {
    let Some(q) = uri.query() else {
        return Ok(());
    };
    for pair in q.split('&') {
        let key = pair
            .split('=')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if FORBIDDEN_QUERY_PARAMS.contains(&key.as_str()) {
            return Err((
                StatusCode::FORBIDDEN,
                "aifina.archive.link_inheritance_forbidden",
                "archive access cannot be inherited via query-string token or reference",
            ));
        }
    }
    Ok(())
}

fn problem_response(
    status: StatusCode,
    code: &str,
    detail: &str,
    bundle_version: Option<&str>,
    last_confirmed_op: Option<&ExportLastConfirmedOp>,
) -> Response<Body> {
    let body = json!({
        "type": format!("urn:axioma:problem:{code}"),
        "status": status.as_u16(),
        "code": code,
        "detail": detail,
        "retryAction": "reverify_access",
        "salesActivated": false,
        "writeAccessEnabled": false,
        "bundleVersion": bundle_version.unwrap_or(ORG_ARCHIVE_SCHEMA_VERSION),
        "lastConfirmedOp": last_confirmed_op,
    });
    let bytes = canonicalize_jcs_bytes(&body).unwrap_or_default();
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/problem+json")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn check_base_caller(
    state: &ApiState,
    pctx: &PipelineRequestContext,
    uri: &Uri,
    require_owner: bool,
) -> Result<(), (StatusCode, &'static str, &'static str)> {
    reject_query_inheritance(uri)?;
    if pctx.tenant_ctx.actor_kind != ActorKind::Human {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.human_required",
            "full organization archive requires a verified human session",
        ));
    }
    if pctx.partner_binding.is_some() {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.partner_session_forbidden",
            "partner staff session cannot access full organization archive",
        ));
    }
    if pctx.tenant_ctx.visible_direction_ids != "*" {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.direction_scope_denied",
            "full organization archive requires all-direction scope",
        ));
    }
    let role = pctx.tenant_ctx.active_role_id.as_str();
    if (require_owner && !is_owner_role(role)) || (!require_owner && !is_full_export_role(role)) {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.full_export_denied",
            "caller lacks org.archive.full_export authority",
        ));
    }
    let live_policy = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
    if pctx.tenant_ctx.policy_epoch != live_policy {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.auth.policy_epoch_stale",
            "policy epoch changed; reverify access",
        ));
    }
    let live_staff = state.current_staff_epoch(&pctx.tenant_ctx.actor_id);
    if pctx.tenant_ctx.staff_epoch < live_staff {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.auth.partner_staff_revoked",
            "actor grant revoked; reverify access",
        ));
    }
    Ok(())
}

fn check_task_access(
    state: &ApiState,
    pctx: &PipelineRequestContext,
    task: &ArchiveExportTask,
    now_utc: u64,
) -> Result<(), (StatusCode, &'static str, &'static str)> {
    // Organization isolation strictly before revealing status or metadata.
    if task.org_id != pctx.tenant_ctx.org_id.as_str() {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.org_mismatch",
            "archive export belongs to a different organization",
        ));
    }
    if task.closed {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.release_revoked",
            "archive export was closed; old links are permanently disabled",
        ));
    }
    if now_utc > task.expires_at_utc {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.request_expired",
            "archive export download window expired",
        ));
    }
    if is_terminated(state, &pctx.tenant_ctx.org_id)
        && task
            .post_termination_auth_ref
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.post_termination_auth_required",
            "post-termination archive export requires separate E60 authorization",
        ));
    }
    if !task.grant_active {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.grant_revoked",
            "archive export grant was revoked; request owner reauthorization",
        ));
    }
    let live_policy = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
    if task.bound_policy_epoch != live_policy {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.grant_revoked",
            "policy epoch changed since grant issuance; request owner reauthorization",
        ));
    }
    if task.granted_to_actor_id != pctx.tenant_ctx.actor_id.as_str()
        || task.granted_to_role_id != pctx.tenant_ctx.active_role_id
    {
        return Err((
            StatusCode::FORBIDDEN,
            "aifina.archive.role_changed",
            "caller identity or role differs from the authorized archive grant",
        ));
    }
    Ok(())
}

fn task_summary_json(state: &ApiState, task: &ArchiveExportTask) -> Value {
    json!({
        "exportId": task.export_id,
        "orgId": task.org_id,
        "requiredCapability": FULL_EXPORT_CAPABILITY,
        "bundleVersion": task.bundle_version,
        "snapshotPosition": task.snapshot_position,
        "manifestBlake3Hex": task.manifest_blake3_hex,
        "grantVersion": task.active_grant_version,
        "grantedToActorId": task.granted_to_actor_id,
        "grantedToRoleId": task.granted_to_role_id,
        "partCount": task.parts.len(),
        "expiresAtUtc": task.expires_at_utc,
        "postTerminationAuthRef": task.post_termination_auth_ref,
        "lastConfirmedOp": task.last_confirmed_op,
        "closed": task.closed,
        "grantActive": task.grant_active,
        "serviceTerminated": is_terminated(state, &OrgId::parse(&task.org_id).unwrap_or_else(|_| state.default_org_id.clone())),
        "salesActivated": false,
        "writeAccessEnabled": false,
    })
}

fn now_secs(state: &ApiState) -> u64 {
    u64::try_from(current_epoch_secs(state).max(0)).unwrap_or(0)
}

/// Releases an uncommitted Barrier-8 in-memory `InProgress` lease on exit so subsequent
/// retries always re-enter `org_archive` and re-verify live grant/revocation state instead
/// of stalling on `409 command_in_progress` or replaying a stale pre-revocation receipt.
struct BarrierLeaseGuard<'a> {
    state: &'a ApiState,
    pctx: &'a PipelineRequestContext,
}

impl Drop for BarrierLeaseGuard<'_> {
    fn drop(&mut self) {
        if self.state.placement_router.is_none()
            && let Some(claim) = &self.pctx.idempotency_claim
        {
            self.state.idempotency.release_lease(
                self.pctx.tenant_ctx.org_id.as_str(),
                &claim.command_key,
                &claim.idempotency_key,
                &claim.lease_token,
            );
        }
    }
}

async fn handle_create_export(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    uri: Uri,
    body: Bytes,
) -> Response<Body> {
    let _lease_guard = BarrierLeaseGuard {
        state: &state,
        pctx: &pctx,
    };
    if let Err((status, code, detail)) = check_base_caller(&state, &pctx, &uri, false) {
        return problem_response(status, code, detail, None, None);
    }
    let parsed_val = match parse_json_body_strict(&body) {
        Ok(v) => v,
        Err(e) => {
            return problem_response(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY),
                &e.code,
                &e.detail,
                None,
                None,
            );
        }
    };
    let parsed: CreateExportBody = match serde_json::from_value(parsed_val) {
        Ok(v) => v,
        Err(e) => {
            return problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.validation.invalid_payload",
                &e.to_string(),
                None,
                None,
            );
        }
    };
    if parsed.idempotency_key.trim().is_empty() {
        return problem_response(
            StatusCode::UNPROCESSABLE_ENTITY,
            "aifina.validation.invalid_payload",
            "idempotencyKey must not be empty",
            None,
            None,
        );
    }
    let terminated = is_terminated(&state, &pctx.tenant_ctx.org_id);
    if terminated
        && parsed
            .post_termination_auth_ref
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
    {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.post_termination_auth_required",
            "post-termination archive export requires separate E60 authorization",
            None,
            None,
        );
    }

    let now = now_secs(&state);
    let ttl = parsed.ttl_secs.unwrap_or(3600).clamp(60, 86_400);
    let digest = hex::encode(Sha256::digest(
        format!(
            "{}:{}:{}",
            pctx.tenant_ctx.org_id,
            parsed.snapshot_position,
            parsed.post_termination_auth_ref.as_deref().unwrap_or("")
        )
        .as_bytes(),
    ));
    let org_key = pctx.tenant_ctx.org_id.as_str().to_owned();
    let idem_key = (org_key.clone(), parsed.idempotency_key.clone());

    let parts = if let Some(b64_parts) = parsed.parts_base64 {
        use base64::Engine;
        let mut decoded = Vec::with_capacity(b64_parts.len());
        for p in b64_parts {
            match base64::engine::general_purpose::STANDARD.decode(p) {
                Ok(b) => decoded.push(b),
                Err(_) => {
                    return problem_response(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        "aifina.validation.invalid_payload",
                        "invalid base64 part payload",
                        None,
                        None,
                    );
                }
            }
        }
        decoded
    } else {
        vec![
            format!("manifest:pos={}", parsed.snapshot_position).into_bytes(),
            format!("originals:org={org_key}:pos={}", parsed.snapshot_position).into_bytes(),
        ]
    };

    let Ok(mut g) = state.org_archive.inner.lock() else {
        return problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "aifina.archive.internal_error",
            "archive state lock unavailable",
            None,
            None,
        );
    };
    if let Some(existing_id) = g.idempotency.get(&idem_key).cloned()
        && let Some(existing) = g.tasks.get(&existing_id)
    {
        if existing.content_digest_hex != digest {
            return problem_response(
                StatusCode::CONFLICT,
                "aifina.archive.idempotency_conflict",
                "idempotency key reused with different export parameters",
                Some(&existing.bundle_version),
                Some(&existing.last_confirmed_op),
            );
        }
        if let Err((status, code, detail)) = check_task_access(&state, &pctx, existing, now) {
            return problem_response(
                status,
                code,
                detail,
                Some(&existing.bundle_version),
                Some(&existing.last_confirmed_op),
            );
        }
        return jcs_json_response(StatusCode::OK, &task_summary_json(&state, existing), &[]);
    }

    g.seq += 1;
    let export_id = format!("exp_{:06}", g.seq);
    let last_op = ExportLastConfirmedOp {
        op_id: parsed
            .last_confirmed_op_id
            .unwrap_or_else(|| format!("cmd_{}", parsed.snapshot_position)),
        position: parsed.snapshot_position,
    };
    let manifest_blake3_hex = parsed.manifest_blake3_hex.unwrap_or_else(|| {
        aifina_docs::archive::worm_custody_service::manifest_blake3(
            format!("{export_id}:{org_key}:{}", parsed.snapshot_position).as_bytes(),
        )
        .map(hex::encode)
        .unwrap_or_else(|_| {
            hex::encode(Sha256::digest(
                format!("{export_id}:{org_key}:{}", parsed.snapshot_position).as_bytes(),
            ))
        })
    });
    let live_policy = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
    let task = ArchiveExportTask {
        export_id: export_id.clone(),
        org_id: org_key,
        content_digest_hex: digest,
        bundle_version: ORG_ARCHIVE_SCHEMA_VERSION.to_owned(),
        snapshot_position: parsed.snapshot_position,
        manifest_blake3_hex,
        last_confirmed_op: last_op.clone(),
        expires_at_utc: now.saturating_add(ttl),
        post_termination_auth_ref: parsed.post_termination_auth_ref,
        active_grant_version: 1,
        granted_to_actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        granted_to_role_id: pctx.tenant_ctx.active_role_id.clone(),
        bound_policy_epoch: live_policy,
        grant_active: true,
        closed: false,
        parts,
    };
    let summary = task_summary_json(&state, &task);
    g.audit
        .entry(export_id.clone())
        .or_default()
        .push(ArchiveAuditEvent {
            export_id: export_id.clone(),
            org_id: task.org_id.clone(),
            actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
            role_id: pctx.tenant_ctx.active_role_id.clone(),
            action: "create".to_owned(),
            part_index: None,
            outcome: "allowed".to_owned(),
            reason_code: "ok".to_owned(),
            grant_version: 1,
            at_utc: now,
            bundle_version: task.bundle_version.clone(),
            last_confirmed_op: last_op,
        });
    g.idempotency.insert(idem_key, export_id.clone());
    g.tasks.insert(export_id, task);
    drop(g);
    jcs_json_response(StatusCode::CREATED, &summary, &[])
}

async fn handle_get_status(
    State(state): State<Arc<ApiState>>,
    Path(export_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
    uri: Uri,
) -> Response<Body> {
    if let Err((status, code, detail)) = check_base_caller(&state, &pctx, &uri, false) {
        return problem_response(status, code, detail, None, None);
    }
    let now = now_secs(&state);
    let task = state
        .org_archive
        .inner
        .lock()
        .ok()
        .and_then(|g| g.tasks.get(&export_id).cloned());
    let Some(task) = task else {
        return problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.not_found",
            "archive export not found",
            None,
            None,
        );
    };
    if let Err((status, code, detail)) = check_task_access(&state, &pctx, &task, now) {
        state.org_archive.record_audit(ArchiveAuditEvent {
            export_id: task.export_id.clone(),
            org_id: task.org_id.clone(),
            actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
            role_id: pctx.tenant_ctx.active_role_id.clone(),
            action: "status".to_owned(),
            part_index: None,
            outcome: "denied".to_owned(),
            reason_code: code.to_owned(),
            grant_version: task.active_grant_version,
            at_utc: now,
            bundle_version: task.bundle_version.clone(),
            last_confirmed_op: task.last_confirmed_op.clone(),
        });
        let (leak_ver, leak_op) = if code == "aifina.archive.org_mismatch" {
            (None, None)
        } else {
            (
                Some(task.bundle_version.as_str()),
                Some(&task.last_confirmed_op),
            )
        };
        return problem_response(status, code, detail, leak_ver, leak_op);
    }
    state.org_archive.record_audit(ArchiveAuditEvent {
        export_id: task.export_id.clone(),
        org_id: task.org_id.clone(),
        actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        role_id: pctx.tenant_ctx.active_role_id.clone(),
        action: "status".to_owned(),
        part_index: None,
        outcome: "allowed".to_owned(),
        reason_code: "ok".to_owned(),
        grant_version: task.active_grant_version,
        at_utc: now,
        bundle_version: task.bundle_version.clone(),
        last_confirmed_op: task.last_confirmed_op.clone(),
    });
    jcs_json_response(StatusCode::OK, &task_summary_json(&state, &task), &[])
}

async fn handle_get_part(
    State(state): State<Arc<ApiState>>,
    Path((export_id, part_index)): Path<(String, usize)>,
    Extension(pctx): Extension<PipelineRequestContext>,
    uri: Uri,
) -> Response<Body> {
    if let Err((status, code, detail)) = check_base_caller(&state, &pctx, &uri, false) {
        return problem_response(status, code, detail, None, None);
    }
    let now = now_secs(&state);
    let task = state
        .org_archive
        .inner
        .lock()
        .ok()
        .and_then(|g| g.tasks.get(&export_id).cloned());
    let Some(task) = task else {
        return problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.not_found",
            "archive export not found",
            None,
            None,
        );
    };
    if let Err((status, code, detail)) = check_task_access(&state, &pctx, &task, now) {
        state.org_archive.record_audit(ArchiveAuditEvent {
            export_id: task.export_id.clone(),
            org_id: task.org_id.clone(),
            actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
            role_id: pctx.tenant_ctx.active_role_id.clone(),
            action: "part".to_owned(),
            part_index: Some(part_index),
            outcome: "denied".to_owned(),
            reason_code: code.to_owned(),
            grant_version: task.active_grant_version,
            at_utc: now,
            bundle_version: task.bundle_version.clone(),
            last_confirmed_op: task.last_confirmed_op.clone(),
        });
        let (leak_ver, leak_op) = if code == "aifina.archive.org_mismatch" {
            (None, None)
        } else {
            (
                Some(task.bundle_version.as_str()),
                Some(&task.last_confirmed_op),
            )
        };
        return problem_response(status, code, detail, leak_ver, leak_op);
    }
    let Some(bytes) = task.parts.get(part_index).cloned() else {
        return problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.part_not_found",
            "requested archive part index does not exist",
            Some(&task.bundle_version),
            Some(&task.last_confirmed_op),
        );
    };
    state.org_archive.record_audit(ArchiveAuditEvent {
        export_id: task.export_id.clone(),
        org_id: task.org_id.clone(),
        actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        role_id: pctx.tenant_ctx.active_role_id.clone(),
        action: "part".to_owned(),
        part_index: Some(part_index),
        outcome: "allowed".to_owned(),
        reason_code: "ok".to_owned(),
        grant_version: task.active_grant_version,
        at_utc: now,
        bundle_version: task.bundle_version.clone(),
        last_confirmed_op: task.last_confirmed_op.clone(),
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .header("x-aifina-archive-version", &task.bundle_version)
        .header(
            "x-aifina-archive-grant-version",
            task.active_grant_version.to_string(),
        )
        .header("x-aifina-archive-sales-activated", "false")
        .body(Body::from(bytes))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

async fn handle_revoke(
    State(state): State<Arc<ApiState>>,
    Path(export_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
    uri: Uri,
) -> Response<Body> {
    let _lease_guard = BarrierLeaseGuard {
        state: &state,
        pctx: &pctx,
    };
    if let Err((status, code, detail)) = check_base_caller(&state, &pctx, &uri, true) {
        return problem_response(status, code, detail, None, None);
    }
    let owner_org = state
        .org_archive
        .inner
        .lock()
        .ok()
        .and_then(|g| g.tasks.get(&export_id).map(|t| t.org_id.clone()));
    let Some(org_id) = owner_org else {
        return problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.not_found",
            "archive export not found",
            None,
            None,
        );
    };
    if org_id != pctx.tenant_ctx.org_id.as_str() {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.org_mismatch",
            "archive export belongs to a different organization",
            None,
            None,
        );
    }
    let now = now_secs(&state);
    state.org_archive.revoke_export_grant(
        &export_id,
        pctx.tenant_ctx.actor_id.as_str(),
        &pctx.tenant_ctx.active_role_id,
        now,
    );
    let task = state
        .org_archive
        .inner
        .lock()
        .ok()
        .and_then(|g| g.tasks.get(&export_id).cloned());
    match task {
        Some(t) => jcs_json_response(StatusCode::OK, &task_summary_json(&state, &t), &[]),
        None => problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.not_found",
            "archive export not found",
            None,
            None,
        ),
    }
}

async fn handle_reauthorize(
    State(state): State<Arc<ApiState>>,
    Path(export_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
    uri: Uri,
    body: Bytes,
) -> Response<Body> {
    let _lease_guard = BarrierLeaseGuard {
        state: &state,
        pctx: &pctx,
    };
    if let Err((status, code, detail)) = check_base_caller(&state, &pctx, &uri, true) {
        return problem_response(status, code, detail, None, None);
    }
    let parsed_val = match parse_json_body_strict(&body) {
        Ok(v) => v,
        Err(e) => {
            return problem_response(
                StatusCode::from_u16(e.status).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY),
                &e.code,
                &e.detail,
                None,
                None,
            );
        }
    };
    let parsed: ReauthorizeBody = match serde_json::from_value(parsed_val) {
        Ok(v) => v,
        Err(e) => {
            return problem_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "aifina.validation.invalid_payload",
                &e.to_string(),
                None,
                None,
            );
        }
    };
    if !is_full_export_role(&parsed.granted_to_role_id) {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.full_export_denied",
            "reauthorization target role lacks org.archive.full_export authority",
            None,
            None,
        );
    }
    let now = now_secs(&state);
    let live_policy = state.current_policy_epoch(&pctx.tenant_ctx.org_id);
    let Ok(mut g) = state.org_archive.inner.lock() else {
        return problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "aifina.archive.internal_error",
            "archive state lock unavailable",
            None,
            None,
        );
    };
    let Some(task) = g.tasks.get_mut(&export_id) else {
        return problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.not_found",
            "archive export not found",
            None,
            None,
        );
    };
    if task.org_id != pctx.tenant_ctx.org_id.as_str() {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.org_mismatch",
            "archive export belongs to a different organization",
            None,
            None,
        );
    }
    if task.closed {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.release_revoked",
            "closed archive export cannot be reauthorized",
            Some(&task.bundle_version),
            Some(&task.last_confirmed_op),
        );
    }
    if now > task.expires_at_utc {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.request_expired",
            "expired archive export requires a new request",
            Some(&task.bundle_version),
            Some(&task.last_confirmed_op),
        );
    }
    task.active_grant_version += 1;
    task.granted_to_actor_id = parsed.granted_to_actor_id;
    task.granted_to_role_id = parsed.granted_to_role_id;
    task.bound_policy_epoch = live_policy;
    if let Some(auth_ref) = parsed.post_termination_auth_ref {
        task.post_termination_auth_ref = Some(auth_ref);
    }
    task.grant_active = true;
    let summary = task_summary_json(&state, task);
    let event = ArchiveAuditEvent {
        export_id: task.export_id.clone(),
        org_id: task.org_id.clone(),
        actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        role_id: pctx.tenant_ctx.active_role_id.clone(),
        action: "reauthorize".to_owned(),
        part_index: None,
        outcome: "allowed".to_owned(),
        reason_code: "ok".to_owned(),
        grant_version: task.active_grant_version,
        at_utc: now,
        bundle_version: task.bundle_version.clone(),
        last_confirmed_op: task.last_confirmed_op.clone(),
    };
    g.audit.entry(export_id).or_default().push(event);
    drop(g);
    jcs_json_response(StatusCode::OK, &summary, &[])
}

async fn handle_close(
    State(state): State<Arc<ApiState>>,
    Path(export_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
    uri: Uri,
) -> Response<Body> {
    let _lease_guard = BarrierLeaseGuard {
        state: &state,
        pctx: &pctx,
    };
    if let Err((status, code, detail)) = check_base_caller(&state, &pctx, &uri, true) {
        return problem_response(status, code, detail, None, None);
    }
    let now = now_secs(&state);
    let Ok(mut g) = state.org_archive.inner.lock() else {
        return problem_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "aifina.archive.internal_error",
            "archive state lock unavailable",
            None,
            None,
        );
    };
    let Some(task) = g.tasks.get_mut(&export_id) else {
        return problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.not_found",
            "archive export not found",
            None,
            None,
        );
    };
    if task.org_id != pctx.tenant_ctx.org_id.as_str() {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.org_mismatch",
            "archive export belongs to a different organization",
            None,
            None,
        );
    }
    task.closed = true;
    task.grant_active = false;
    let summary = task_summary_json(&state, task);
    let event = ArchiveAuditEvent {
        export_id: task.export_id.clone(),
        org_id: task.org_id.clone(),
        actor_id: pctx.tenant_ctx.actor_id.as_str().to_owned(),
        role_id: pctx.tenant_ctx.active_role_id.clone(),
        action: "close".to_owned(),
        part_index: None,
        outcome: "allowed".to_owned(),
        reason_code: "aifina.archive.release_revoked".to_owned(),
        grant_version: task.active_grant_version,
        at_utc: now,
        bundle_version: task.bundle_version.clone(),
        last_confirmed_op: task.last_confirmed_op.clone(),
    };
    g.audit.entry(export_id).or_default().push(event);
    drop(g);
    jcs_json_response(StatusCode::OK, &summary, &[])
}

async fn handle_history(
    State(state): State<Arc<ApiState>>,
    Path(export_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
    uri: Uri,
) -> Response<Body> {
    if let Err((status, code, detail)) = check_base_caller(&state, &pctx, &uri, true) {
        return problem_response(status, code, detail, None, None);
    }
    let Some(task) = state
        .org_archive
        .inner
        .lock()
        .ok()
        .and_then(|g| g.tasks.get(&export_id).cloned())
    else {
        return problem_response(
            StatusCode::NOT_FOUND,
            "aifina.archive.not_found",
            "archive export not found",
            None,
            None,
        );
    };
    if task.org_id != pctx.tenant_ctx.org_id.as_str() {
        return problem_response(
            StatusCode::FORBIDDEN,
            "aifina.archive.org_mismatch",
            "archive export belongs to a different organization",
            None,
            None,
        );
    }
    let events = state.org_archive.audit_log(&export_id);
    jcs_json_response(
        StatusCode::OK,
        &json!({
            "exportId": task.export_id,
            "orgId": task.org_id,
            "bundleVersion": task.bundle_version,
            "closed": task.closed,
            "events": events,
            "salesActivated": false,
        }),
        &[],
    )
}
