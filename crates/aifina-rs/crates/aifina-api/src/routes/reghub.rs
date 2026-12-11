//! `RegHub` capability minting (`af_cap_` + 256-bit CSPRNG, SHA-256-only storage, constant-time
//! verification, `401 aifina.capability.revoked` on Kill-Switch `trip()`) and module command seam.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_reghub::FourBarrierKillSwitchCoordinator;
use axum::Router;
use axum::body::Body;
use axum::extract::{Extension, Path, State};
use axum::http::{Response, StatusCode};
use axum::routing::post;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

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

#[derive(Debug, Clone)]
struct CapRecord {
    sha: [u8; 32],
    session_org_mod: (String, String, String),
    generation: u64,
    scopes: Vec<String>,
    expires_at_ms: i64,
}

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

/// Server-side capability token store storing strictly `sha256(token)` digests.
#[derive(Default)]
pub struct CapabilityTokenStore {
    records: Mutex<Vec<CapRecord>>,
    granted_by_module: Mutex<HashMap<String, Vec<String>>>,
}

impl CapabilityTokenStore {
    /// Registers allowed scopes for `module_id` (foreign scopes fail closed).
    pub fn register_granted_scopes(&self, module_id: impl Into<String>, scopes: Vec<String>) {
        if let Ok(mut g) = self.granted_by_module.lock() {
            g.insert(module_id.into(), scopes);
        }
    }

    /// Number of stored SHA-256 digests (zero plaintext tokens retained).
    #[must_use]
    pub fn stored_digest_count(&self) -> usize {
        self.records.lock().map_or(0, |g| g.len())
    }

    /// Mints an opaque `af_cap_*` token bound to `(session_id, org_id, module_id, generation)`.
    pub fn mint(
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
        let allowed = self
            .granted_by_module
            .lock()
            .ok()
            .and_then(|g| g.get(module_id).cloned())
            .unwrap_or_default();
        if !req_scopes.iter().all(|s| allowed.iter().any(|a| a == s)) {
            return Err(err(
                "aifina.auth.permission_denied",
                403,
                "scopes exceed granted module scopes",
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
        // A token that was never stored must not be handed out, and expired digests are dropped
        // here so repeated minting cannot grow the store without bound.
        let mut g = self.records.lock().map_err(|_| {
            err(
                "aifina.internal.unexpected",
                500,
                "capability store unavailable",
            )
        })?;
        let now_ms = now_secs.saturating_mul(1000);
        g.retain(|r| r.expires_at_ms > now_ms);
        g.push(CapRecord {
            sha: Sha256::digest(token.as_bytes()).into(),
            session_org_mod: (
                ctx.session_id.to_string(),
                ctx.org_id.to_string(),
                module_id.to_owned(),
            ),
            generation,
            scopes: req_scopes.to_vec(),
            expires_at_ms,
        });
        drop(g);
        Ok(MintedCapabilityResponse {
            capability_token: token,
            expires_at_epoch_ms: expires_at_ms,
            granted_scopes: req_scopes.to_vec(),
        })
    }

    /// Constant-time SHA-256 verification failing with `401 aifina.capability.revoked` on `trip()`.
    pub fn verify(
        &self,
        ctx: &TenantCtx,
        token: &str,
        module_id: &str,
        scope: &str,
        now_secs: i64,
        coord: &FourBarrierKillSwitchCoordinator,
    ) -> Result<(), ProblemDetails> {
        let digest: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let rec = self
            .records
            .lock()
            .ok()
            .and_then(|g| g.iter().find(|r| bool::from(r.sha.ct_eq(&digest))).cloned())
            .ok_or_else(|| capability_revoked("unknown or revoked capability token"))?;
        if now_secs.saturating_mul(1000) >= rec.expires_at_ms
            || rec.session_org_mod.0 != ctx.session_id.as_str()
            || rec.session_org_mod.1 != ctx.org_id.as_str()
            || rec.session_org_mod.2 != module_id
            || !rec.scopes.iter().any(|s| s == scope)
        {
            return Err(capability_revoked(
                "capability token expired or out of scope",
            ));
        }
        match coord.acquire_in_flight(module_id) {
            Ok((_, _, live_gen)) if live_gen == rec.generation => Ok(()),
            _ => Err(capability_revoked(
                "module tripped by Kill-Switch; capability token revoked",
            )),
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

async fn handle_capability_mint(
    State(state): State<Arc<ApiState>>,
    Extension(pctx): Extension<PipelineRequestContext>,
) -> Response<Body> {
    let Ok(r) = serde_json::from_value::<MintReq>(pctx.parsed_body) else {
        return bad_payload("invalid mint payload");
    };
    let coord = state.reghub_killswitch.load();
    match state.reghub_capabilities.mint(
        &pctx.tenant_ctx,
        &r.module_id,
        &r.scopes,
        r.ttl_seconds,
        current_epoch_secs(&state),
        &coord,
    ) {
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
    let coord = state.reghub_killswitch.load();
    match state.reghub_capabilities.verify(
        &pctx.tenant_ctx,
        &r.capability_token,
        &r.module_id,
        &r.scope,
        current_epoch_secs(&state),
        &coord,
    ) {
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

/// Mounts `RegHub` capability and module command routes.
pub(crate) fn router() -> Router<Arc<ApiState>> {
    Router::new()
        .route(CAPABILITY_MINT_PATH, post(handle_capability_mint))
        .route(CAPABILITY_VERIFY_PATH, post(handle_capability_verify))
        .route(
            "/api/v1/reghub/modules/{moduleId}/invoke",
            post(handle_module_invoke),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantId};
    use aifina_reghub::{FLAG_ACTIVE, PluginSlotState};
    use std::sync::atomic::{AtomicU8, AtomicU32};

    #[test]
    fn minting_drops_expired_digests() -> Result<(), Box<dyn std::error::Error>> {
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            tenant_id: TenantId::generate(),
            session_id: SessionId::generate(),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: CommandReceiptId::generate(),
            visible_direction_ids: "*".into(),
            read_sensitive: false,
        };
        let slot = PluginSlotState::Active {
            generation: 1,
            artifact_sha256: [3; 32],
            runtime_flag: Arc::new(AtomicU8::new(FLAG_ACTIVE)),
            in_flight: Arc::new(AtomicU32::new(0)),
        };
        let coord =
            FourBarrierKillSwitchCoordinator::new(HashMap::from([("ext.cap".into(), slot)]));
        let store = CapabilityTokenStore::default();
        store.register_granted_scopes("ext.cap", vec!["docs:invoice:read".into()]);
        let scopes = ["docs:invoice:read".to_owned()];
        for now in [1_000, 1_005, 1_020] {
            store
                .mint(&ctx, "ext.cap", &scopes, 15, now, &coord)
                .map_err(|_| "mint")?;
        }
        // The first two tokens expired at 1_015 and 1_020; only the newest digest remains.
        assert_eq!(store.stored_digest_count(), 1);
        Ok(())
    }
}
