//! `RegHub` capability minting (`af_cap_` + 256-bit CSPRNG, SHA-256-only storage, constant-time
//! verification, `401 aifina.capability.revoked` on Kill-Switch `trip()`) and module command seam.

use std::sync::Arc;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_reghub::FourBarrierKillSwitchCoordinator;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, Query, State};
use axum::http::{Response, StatusCode};
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
mod store;
pub use store::CapabilityTokenStore;

use crate::middleware::killswitch_guard::killswitch_problem_response;
use crate::middleware::{PipelineRequestContext, current_epoch_secs};
use crate::router::{ApiState, dispatch_idempotent_command};
use crate::wire::{jcs_json_response, jcs_problem_response};

/// Path for minting narrow opaque SEP-1865 capability tokens.
pub const CAPABILITY_MINT_PATH: &str = "/api/v1/reghub/capability/mint";
/// Path for verifying narrow opaque capability tokens against live Kill-Switch generations.
pub const CAPABILITY_VERIFY_PATH: &str = "/api/v1/reghub/capability/verify";
/// Path prefix for mutating `RegHub` module invocations protected by Barrier 6 -> Barrier 7.
pub const MODULE_INVOKE_PREFIX: &str = "/api/v1/reghub/modules/";

/// Wire response returned by `POST /api/v1/reghub/capability/mint`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct MintedCapabilityResponse {
    /// Opaque `af_cap_` + 256-bit CSPRNG token (returned once; only SHA-256 is stored).
    pub capability_token: String,
    /// Server-clock expiration timestamp in Unix epoch milliseconds.
    pub expires_at_epoch_ms: i64,
    /// Verified granted scopes bound to this token.
    pub granted_scopes: Vec<String>,
}

impl CapabilityTokenStore {
    /// Mints an opaque `af_cap_*` token bound to `(session_id, org_id, module_id, generation)`.
    pub async fn mint(
        &self,
        ctx: &TenantCtx,
        module_id: &str,
        req_scopes: &[String],
        ttl_secs: i64,
        now_secs: i64,
        coord: &FourBarrierKillSwitchCoordinator,
    ) -> Result<MintedCapabilityResponse, Box<Response<Body>>> {
        let corr = ctx.correlation_id.to_string();
        let err = |code: &str, st: u16, msg: &str| {
            let p = ProblemDetails::from_code(code, msg)
                .with_status(st)
                .with_instance(CAPABILITY_MINT_PATH)
                .with_correlation_id(corr.clone());
            Box::new(jcs_problem_response(&p))
        };
        if module_id.trim().is_empty()
            || !(15..=300).contains(&ttl_secs)
            || !(1..=8).contains(&req_scopes.len())
            || !req_scopes.iter().all(|s| is_valid_capability_scope(s))
        {
            return Err(err(
                "aifina.validation.invalid_payload",
                422,
                "invalid scopes or ttlSeconds (15..=300)",
            ));
        }
        let (_, _, generation) = coord.acquire_in_flight(module_id).map_err(|r| {
            Box::new(killswitch_problem_response(
                r.as_str(),
                r.is_retryable(),
                CAPABILITY_MINT_PATH,
                &corr,
            ))
        })?;
        let mut raw = [0u8; 32];
        if getrandom::fill(&mut raw).is_err() {
            return Err(err("aifina.internal.unexpected", 500, "CSPRNG unavailable"));
        }
        let token = format!("af_cap_{}", hex::encode(raw));
        let expires_at_ms = now_secs.saturating_add(ttl_secs).saturating_mul(1000);
        self.write(ctx,"mint",json!({"module":module_id,"scopes":req_scopes,"generation":generation,
            "digest":hex::encode(Sha256::digest(token.as_bytes())),"expiry":expires_at_ms,"now":now_secs.saturating_mul(1000)}))
            .await.map_err(|p|Box::new(jcs_problem_response(&p.with_instance(CAPABILITY_MINT_PATH).with_correlation_id(corr))))?;
        Ok(MintedCapabilityResponse {
            capability_token: token,
            expires_at_epoch_ms: expires_at_ms,
            granted_scopes: req_scopes.to_vec(),
        })
    }

    /// Constant-time SHA-256 verification failing with `401 aifina.capability.revoked` on `trip()`.
    pub async fn verify(
        &self,
        ctx: &TenantCtx,
        token: &str,
        module_id: &str,
        scope: &str,
        now_secs: i64,
        coord: &FourBarrierKillSwitchCoordinator,
    ) -> Result<(), ProblemDetails> {
        let fail = || capability_revoked("token expired, out of scope or revoked");
        let (_, _, generation) = coord.acquire_in_flight(module_id).map_err(|_| fail())?;
        let active=self.read(ctx,"verify",json!({"digest":hex::encode(Sha256::digest(token.as_bytes())),
            "module":module_id,"scope":scope,"generation":generation,"now":now_secs.saturating_mul(1000)})).await?;
        if active == true
            && coord
                .acquire_in_flight(module_id)
                .is_ok_and(|(_, _, g)| g == generation)
        {
            Ok(())
        } else {
            Err(fail())
        }
    }
}

fn capability_revoked(detail: &str) -> ProblemDetails {
    let mut p = ProblemDetails::from_code("aifina.capability.revoked", detail).with_status(401);
    p.problem_type = "urn:aifina:problem:capability:revoked".to_owned();
    p.title = "Capability Token Revoked".to_owned();
    p.category = "PERMISSION_FAILURE".to_owned();
    p
}

/// Validates narrow capability scope grammar `^[a-z]+:[a-z_]+:(read|write_draft)$`.
#[must_use]
pub fn is_valid_capability_scope(scope: &str) -> bool {
    let mut parts = scope.split(':');
    let (Some(d), Some(r), Some(a), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    !d.is_empty()
        && d.bytes().all(|b| b.is_ascii_lowercase())
        && !r.is_empty()
        && r.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')
        && matches!(a, "read" | "write_draft")
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MintReq {
    #[serde(alias = "extensionId")]
    module_id: String,
    scopes: Vec<String>,
    ttl_seconds: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifyReq {
    capability_token: String,
    module_id: String,
    scope: String,
}

fn bad_payload(msg: &str) -> Response<Body> {
    jcs_problem_response(
        &ProblemDetails::from_code("aifina.validation.invalid_payload", msg).with_status(422),
    )
}

async fn coordinator(
    state: &ApiState,
    store: &CapabilityTokenStore,
    ctx: &TenantCtx,
    module: &str,
) -> Result<Arc<FourBarrierKillSwitchCoordinator>, ProblemDetails> {
    let host = state.reghub_killswitch.load_full();
    if host.module_epochs_map().contains_key(module) {
        return Ok(host);
    }
    Ok(store.live_modules(ctx).await?.coordinator.clone())
}

async fn handle_capability_mint(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let Ok(r) = serde_json::from_value::<MintReq>(pctx.parsed_body) else {
        return bad_payload("invalid mint payload");
    };
    let Some(store) = &state.reghub_capabilities else {
        return jcs_problem_response(&store::unavailable());
    };
    let coord = match coordinator(&state, store, &pctx.tenant_ctx, &r.module_id).await {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p),
    };
    match store
        .mint(
            &pctx.tenant_ctx,
            &r.module_id,
            &r.scopes,
            r.ttl_seconds,
            current_epoch_secs(&state),
            &coord,
        )
        .await
    {
        Ok(m) => jcs_json_response(StatusCode::CREATED, &m, &[]),
        Err(resp) => *resp,
    }
}

async fn handle_capability_verify(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let Ok(r) = serde_json::from_value::<VerifyReq>(pctx.parsed_body) else {
        return bad_payload("invalid verify payload");
    };
    let Some(store) = &state.reghub_capabilities else {
        return jcs_problem_response(&store::unavailable());
    };
    let coord = match coordinator(&state, store, &pctx.tenant_ctx, &r.module_id).await {
        Ok(v) => v,
        Err(p) => return jcs_problem_response(&p),
    };
    match store
        .verify(
            &pctx.tenant_ctx,
            &r.capability_token,
            &r.module_id,
            &r.scope,
            current_epoch_secs(&state),
            &coord,
        )
        .await
    {
        Ok(()) => jcs_json_response(StatusCode::OK, &serde_json::json!({"active": true}), &[]),
        Err(p) => jcs_problem_response(&p),
    }
}

async fn handle_module_invoke(
    State(state): State<Arc<ApiState>>,
    Path(module_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let cmd = format!("reghub.module.{module_id}.invoke");
    dispatch_idempotent_command(
        state,
        pctx,
        &cmd,
        StatusCode::OK,
        |_| serde_json::json!({"moduleId": module_id, "accepted": true}),
    )
    .await
}

async fn module_details(
    State(state): State<Arc<ApiState>>,
    Path(module): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let Some(store) = &state.reghub_capabilities else {
        return jcs_problem_response(&store::unavailable());
    };
    store.module_response(&pctx.tenant_ctx, &module).await
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginCatalogQuery {
    #[serde(default)]
    cursor: Option<String>,
    #[serde(default)]
    limit: Option<i64>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    installation_id: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PluginCompatQuery {
    #[serde(default)]
    installation_id: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

fn plugin_denied(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", detail)
        .with_status(403)
        .with_retryable(false)
}

async fn handle_list_plugins(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<PluginCatalogQuery>,
) -> Response<Body> {
    let ctx = &pctx.tenant_ctx;
    let now = current_epoch_secs(&state);
    let persona = match aifina_authz::PersonaId::for_navigation(&ctx.active_role_id) {
        Some(p) => p,
        None => return jcs_problem_response(&plugin_denied("Unsupported persona")),
    };
    let snap = match state.authz.compile_snapshot_for_ctx(ctx, now) {
        Ok(s) => s,
        Err(_) => return jcs_problem_response(&plugin_denied("Assignment expired or revoked")),
    };
    let instance_scope = persona == aifina_authz::PersonaId::InstanceAdmin;
    let expected_scope = if instance_scope { "instance" } else { "org" };
    if let Some(req_scope) = q.scope.as_deref().map(str::trim).filter(|s| !s.is_empty())
        && req_scope != expected_scope
    {
        return jcs_problem_response(&plugin_denied("Requested scope does not match active role"));
    }
    if !super::admin_access::permits_live(&state, ctx, "plugin.catalog.read", now) {
        return jcs_problem_response(&plugin_denied("Missing plugin.catalog.read ability"));
    }
    let can_enable_org =
        !instance_scope && super::admin_access::permits_live(&state, ctx, "plugin.org.enable", now);
    let Some(store) = &state.reghub_capabilities else {
        return jcs_problem_response(&store::unavailable());
    };
    let (view_key, filters) = if instance_scope {
        (
            "instance_plugins",
            json!({
                "cursor": q.cursor.unwrap_or_default(),
                "limit": q.limit.unwrap_or(50).clamp(1, 100),
                "installationId": q.installation_id.unwrap_or_default(),
            }),
        )
    } else {
        (
            "catalog",
            json!({
                "cursor": q.cursor.unwrap_or_default(),
                "limit": q.limit.unwrap_or(50).clamp(1, 100),
            }),
        )
    };
    match store.read(ctx, view_key, filters).await {
        Ok(mut data) => {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("scopeKind".to_owned(), json!(expected_scope));
                obj.insert(
                    "permissionsVersion".to_owned(),
                    json!(format!("p{}", snap.rules_version)),
                );
                obj.insert("canReadCatalog".to_owned(), json!(true));
                if instance_scope {
                    obj.insert("canReadVersions".to_owned(), json!(true));
                }
                obj.insert("canEnableOrg".to_owned(), json!(can_enable_org));
                obj.insert("financialData".to_owned(), json!(false));
            }
            jcs_json_response(
                StatusCode::OK,
                &data,
                &[("cache-control", "private, no-store".to_owned())],
            )
        }
        Err(p) => jcs_problem_response(&p),
    }
}

async fn handle_plugin_compatibility(
    State(state): State<Arc<ApiState>>,
    Path(module_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
    Query(q): Query<PluginCompatQuery>,
) -> Response<Body> {
    let ctx = &pctx.tenant_ctx;
    let now = current_epoch_secs(&state);
    let persona = match aifina_authz::PersonaId::for_navigation(&ctx.active_role_id) {
        Some(p) => p,
        None => return jcs_problem_response(&plugin_denied("Unsupported persona")),
    };
    if persona != aifina_authz::PersonaId::InstanceAdmin {
        return jcs_problem_response(&plugin_denied(
            "Instance admin persona required for compatibility check",
        ));
    }
    let snap = match state.authz.compile_snapshot_for_ctx(ctx, now) {
        Ok(s) => s,
        Err(_) => return jcs_problem_response(&plugin_denied("Assignment expired or revoked")),
    };
    if !super::admin_access::permits_live(&state, ctx, "plugin.catalog.read", now) {
        return jcs_problem_response(&plugin_denied("Missing plugin.catalog.read ability"));
    }
    let Some(store) = &state.reghub_capabilities else {
        return jcs_problem_response(&store::unavailable());
    };
    match store
        .read(
            ctx,
            "instance_plugin_compat",
            json!({
                "module": module_id,
                "installationId": q.installation_id.unwrap_or_default(),
                "version": q.version.unwrap_or_default(),
            }),
        )
        .await
    {
        Ok(mut data) => {
            if let Some(obj) = data.as_object_mut() {
                obj.insert(
                    "permissionsVersion".to_owned(),
                    json!(format!("p{}", snap.rules_version)),
                );
                obj.insert("financialData".to_owned(), json!(false));
            }
            jcs_json_response(
                StatusCode::OK,
                &data,
                &[("cache-control", "private, no-store".to_owned())],
            )
        }
        Err(p) => jcs_problem_response(&p),
    }
}

async fn handle_review_plugin(
    State(state): State<Arc<ApiState>>,
    Path(module_id): Path<String>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let ctx = &pctx.tenant_ctx;
    let now = current_epoch_secs(&state);
    let snap = match state.authz.compile_snapshot_for_ctx(ctx, now) {
        Ok(s) => s,
        Err(_) => return jcs_problem_response(&plugin_denied("Assignment expired or revoked")),
    };
    if !super::admin_access::permits_live(&state, ctx, "plugin.catalog.read", now) {
        return jcs_problem_response(&plugin_denied("Missing plugin.catalog.read ability"));
    }
    let Some(store) = &state.reghub_capabilities else {
        return jcs_problem_response(&store::unavailable());
    };
    match store
        .read(ctx, "module", json!({"module": module_id}))
        .await
    {
        Ok(module) => {
            let body = json!({
                "orgId": ctx.org_id.as_str(),
                "permissionsVersion": format!("p{}", snap.rules_version),
                "module": module,
                "financialData": false,
            });
            jcs_json_response(
                StatusCode::OK,
                &body,
                &[("cache-control", "private, no-store".to_owned())],
            )
        }
        Err(p) if p.status == 409 => jcs_problem_response(
            &ProblemDetails::from_code(
                "aifina.reghub.not_found",
                "Module not found in organization catalog",
            )
            .with_status(404),
        ),
        Err(p) => jcs_problem_response(&p),
    }
}

/// Mounts `RegHub` capability and module command routes.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route("/api/v1/plugins", get(handle_list_plugins))
        .route("/api/v1/plugins/{moduleId}", get(handle_review_plugin))
        .route(
            "/api/v1/plugins/{moduleId}/compatibility",
            get(handle_plugin_compatibility),
        )
        .route("/api/v1/reghub/installed/{module}", get(module_details))
        .route(CAPABILITY_MINT_PATH, post(handle_capability_mint))
        .route(CAPABILITY_VERIFY_PATH, post(handle_capability_verify))
        .route(
            "/api/v1/reghub/modules/{moduleId}/invoke",
            post(handle_module_invoke),
        )
}

#[cfg(test)]
#[path = "../../tests/support/reghub.rs"]
pub(crate) mod fixture;
#[cfg(test)]
mod tests {
    use super::*;

    use aifina_reghub::{FLAG_ACTIVE, PluginSlotState};
    use std::sync::atomic::{AtomicU8, AtomicU32};

    use std::collections::HashMap;
    #[tokio::test]
    async fn minting_drops_expired_digests() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = aifina_testkit::human_ctx("org_admin");
        let slot = PluginSlotState::Active {
            generation: 1,
            artifact_sha256: [3; 32],
            runtime_flag: Arc::new(AtomicU8::new(FLAG_ACTIVE)),
            in_flight: Arc::new(AtomicU32::new(0)),
        };
        let coord =
            FourBarrierKillSwitchCoordinator::new(HashMap::from([("ext.cap".into(), slot)]));
        let (_dir, host) = fixture::fixture(&ctx).await?;
        let store = CapabilityTokenStore::sqlite(host);
        store
            .register_granted_scopes(&ctx, "ext.cap", &["docs:invoice:read".into()])
            .await?;
        let scopes = ["docs:invoice:read".to_owned()];
        for now in [1_000, 1_005, 1_020] {
            store
                .mint(&ctx, "ext.cap", &scopes, 15, now, &coord)
                .await
                .map_err(|_| "mint")?;
        }
        // The first two tokens expired at 1_015 and 1_020; only the newest digest remains.
        assert_eq!(store.stored_digest_count(&ctx).await?, 1);
        Ok(())
    }
}
