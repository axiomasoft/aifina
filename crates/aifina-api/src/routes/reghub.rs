//! `RegHub` capability minting (`af_cap_` + 256-bit CSPRNG, SHA-256-only storage, constant-time
//! verification, `401 aifina.capability.revoked` on Kill-Switch `trip()`) and module command seam.

use std::sync::Arc;

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_reghub::FourBarrierKillSwitchCoordinator;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, State};
use axum::http::{Response, StatusCode};
use axum::routing::post;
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

/// Mounts `RegHub` capability and module command routes.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(
            "/api/v1/reghub/installed/{module}",
            axum::routing::get(module_details),
        )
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
