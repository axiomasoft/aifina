//! Partner runtime helpers for `aifina-api`:
//! - Task-local [`ActivePartnerContext`] carrying verified `(firm, staff, org, 3 epochs, lane, assertion_exp)`.
//! - Fail-closed partner assertion Ed25519 key loading (`PgServerConfig` -> `PartnerAssertionSigner` + `PartnerAssertionVerifier`).
//! - Cross-replica PostgreSQL `LISTEN aifina_partner_invalidation` post-commit signal consumer.
//! - Direct `CommandBus` / TX2 partner + delegator verification and CP `FOR SHARE` commit lock guard (`tx2_guard`).

pub mod tx2_guard;

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use ed25519_dalek::VerifyingKey;
use aifina_core::{ActorId, ProblemDetails};
use aifina_partners::assertion::{PartnerAssertionSigner, PartnerAssertionVerifier};
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::staff_epoch_revoker::{
    PartnerEpochRepository as _, PartnerStaffEpochCache, StaffRevocationRecord,
};
use serde_json::Value;
use aifina_store_pg::PgPartnerEpochRepository;
use aifina_store_pg::{PgListener, PgPool};
use tokio_util::sync::CancellationToken;

use crate::pii_vault_runtime::load_or_init_external_signing_key;
use crate::ws::WsIntentHub;

pub use tx2_guard::{
    fetch_live_cp_staff_epochs, revalidate_background_step_live_cp,
    verify_and_build_partner_commit_guard,
};

/// Default dedicated `keyId` for PureEdDSA Ed25519 partner context-switch assertions.
pub const DEFAULT_PARTNER_ASSERTION_KEY_ID: &str = "aifina-partner-assert-ed25519-2026-q4";

/// Verified partner execution context attached to an HTTP, MCP, WS, or direct `CommandBus` call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivePartnerContext {
    /// Partner accounting firm ID (`prt_...`).
    pub partner_firm_id: String,
    /// Optional partner staff record ID (`pst_...`).
    pub staff_id: Option<String>,
    /// Staff identity ID (`usr_...`).
    pub staff_identity_id: String,
    /// Client organization ID (`org_...`).
    pub org_id: String,
    /// Verified `cp_partner_firm.staff_epoch`.
    pub staff_epoch: i64,
    /// Verified `cp_partner_staff.assignment_epoch`.
    pub assignment_epoch: i64,
    /// Verified `cp_partner_client_grant.engagement_epoch`.
    pub engagement_epoch: i64,
    /// Active conveyor lane role (`BANK_OPERATOR`, `PRIMARY_DOCS_OPERATOR`, etc.).
    pub lane_role: Option<ConveyorRole>,
    /// Assertion expiry timestamp (Unix seconds), when authenticated via `X-Partner-Assertion`.
    pub assertion_expires_at_secs: Option<i64>,
}

tokio::task_local! {
    static ACTIVE_PARTNER_CTX: Option<ActivePartnerContext>;
}

/// Scopes a verified [`ActivePartnerContext`] for downstream `CommandBus`, `SemanticQuery`, and MCP calls.
pub async fn with_active_partner_ctx<F: Future>(
    ctx: Option<ActivePartnerContext>,
    fut: F,
) -> F::Output {
    ACTIVE_PARTNER_CTX.scope(ctx, fut).await
}

/// Returns the task-local [`ActivePartnerContext`], if scoped.
#[must_use]
pub fn current_active_partner_ctx() -> Option<ActivePartnerContext> {
    ACTIVE_PARTNER_CTX.try_with(Clone::clone).ok().flatten()
}

/// Loads dedicated partner assertion Ed25519 signing key (`keyId`) and builds the trusted
/// [`PartnerAssertionVerifier`] ring. Fails closed (`503`) if signing key is missing, corrupt,
/// or collides with `cp_authority_key_id`.
pub fn load_partner_assertion_keys(
    signing_key_path: Option<&PathBuf>,
    key_id_opt: Option<&str>,
    extra_verifying_keys_path: Option<&PathBuf>,
    extra_verifying_keys_json: Option<&str>,
    cp_authority_key_id: &str,
) -> Result<(Arc<PartnerAssertionSigner>, PartnerAssertionVerifier), ProblemDetails> {
    let key_path = signing_key_path.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            "production PG server requires partner_assertion_signing_key_path (zero hardcoded keys)",
        )
        .with_status(503)
    })?;
    let sk = load_or_init_external_signing_key(key_path, false).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!(
                "partner assertion signing key error: {}",
                e.to_problem_details().detail
            ),
        )
        .with_status(503)
    })?;
    let key_id = key_id_opt
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PARTNER_ASSERTION_KEY_ID)
        .to_owned();
    if key_id == cp_authority_key_id {
        return Err(ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!(
                "partner_assertion_key_id `{key_id}` must be dedicated and distinct from cp_authority_key_id"
            ),
        )
        .with_status(503));
    }
    let signer = PartnerAssertionSigner::new(key_id.clone(), sk)
        .map_err(|e| e.to_problem_details().with_status(503))?;
    let mut verifier = PartnerAssertionVerifier::new();
    verifier.register_key(key_id, signer.verifying_key());

    if extra_verifying_keys_path.is_some() || extra_verifying_keys_json.is_some() {
        let raw = if let Some(p) = extra_verifying_keys_path {
            std::fs::read_to_string(p).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.upstream_unavailable",
                    format!(
                        "failed to read partner_assertion_verifying_keys `{}`: {e}",
                        p.display()
                    ),
                )
                .with_status(503)
            })?
        } else {
            extra_verifying_keys_json.unwrap_or("{}").to_owned()
        };
        register_verifying_keys_json(&mut verifier, &raw)?;
    }

    Ok((Arc::new(signer), verifier))
}

fn register_verifying_keys_json(
    verifier: &mut PartnerAssertionVerifier,
    raw: &str,
) -> Result<(), ProblemDetails> {
    let val: Value = serde_json::from_str(raw).map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("invalid partner_assertion_verifying_keys JSON: {e}"),
        )
        .with_status(503)
    })?;
    let map = val
        .get("keys")
        .and_then(Value::as_object)
        .or_else(|| val.as_object())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "partner_assertion_verifying_keys must be a JSON object",
            )
            .with_status(503)
        })?;
    for (kid, entry) in map {
        let b64 = entry.as_str().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("partner verifying key `{kid}` must be base64 string"),
            )
            .with_status(503)
        })?;
        let bytes = B64_STANDARD.decode(b64.trim()).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("invalid base64 for partner verifying key `{kid}`: {e}"),
            )
            .with_status(503)
        })?;
        let arr: [u8; 32] = bytes.try_into().map_err(|_| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("partner verifying key `{kid}` must be 32 bytes"),
            )
            .with_status(503)
        })?;
        let vk = VerifyingKey::from_bytes(&arr).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("invalid Ed25519 partner verifying key `{kid}`: {e}"),
            )
            .with_status(503)
        })?;
        verifier.register_key(kid.clone(), vk);
    }
    Ok(())
}

/// Connects a PostgreSQL `LISTEN aifina_partner_invalidation` subscription synchronously BEFORE
/// readiness and spawns the cross-replica post-commit invalidation consumer loop.
pub async fn spawn_pg_partner_invalidation_listener(
    cp_pool: PgPool,
    cache: Arc<PartnerStaffEpochCache>,
    ws_hub: Arc<WsIntentHub>,
    epoch_repo: Arc<PgPartnerEpochRepository>,
    signal_delivery_paused: Arc<AtomicBool>,
    shutdown_token: CancellationToken,
) -> Result<(), ProblemDetails> {
    let mut listener = PgListener::connect_with(&cp_pool).await.map_err(|e| {
        ProblemDetails::from_code(
            "aifina.infra.upstream_unavailable",
            format!("partner PG LISTEN connect failed: {e}"),
        )
        .with_status(503)
    })?;
    listener
        .listen("aifina_partner_invalidation")
        .await
        .map_err(|e| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!("partner PG LISTEN subscribe failed: {e}"),
            )
            .with_status(503)
        })?;
    cache.set_subscription_healthy(true);

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown_token.cancelled() => {
                    break;
                }
                notif = listener.recv() => {
                    match notif {
                        Ok(n) => {
                            if signal_delivery_paused.load(Ordering::Acquire) {
                                cache.set_subscription_healthy(false);
                                continue;
                            }
                            apply_invalidation_payload(n.payload(), &cache, &ws_hub);
                        }
                        Err(_) => {
                            cache.set_subscription_healthy(false);
                            ws_hub.notify_partner_invalidation();
                            tokio::select! {
                                _ = shutdown_token.cancelled() => break,
                                _ = tokio::time::sleep(std::time::Duration::from_millis(100)) => {}
                            }
                            if let Ok(mut new_l) = PgListener::connect_with(&cp_pool).await
                                && new_l.listen("aifina_partner_invalidation").await.is_ok()
                                && let Ok(revs) = epoch_repo.load_trusted_revision().await
                            {
                                let now_ms = jiff::Timestamp::now().as_millisecond();
                                cache.seed_trusted_revision(revs, now_ms);
                                listener = new_l;
                                if !signal_delivery_paused.load(Ordering::Acquire) {
                                    cache.set_subscription_healthy(true);
                                }
                            }
                        }
                    }
                }
            }
        }
    });
    Ok(())
}

pub(crate) fn apply_invalidation_payload(
    raw: &str,
    cache: &PartnerStaffEpochCache,
    ws_hub: &WsIntentHub,
) {
    let Ok(val) = serde_json::from_str::<Value>(raw) else {
        cache.set_subscription_healthy(false);
        ws_hub.notify_partner_invalidation();
        return;
    };
    let now_ms = jiff::Timestamp::now().as_millisecond();
    match val.get("kind").and_then(Value::as_str) {
        Some("staff_revoke") => {
            let (Some(firm_id), Some(staff_id), Some(ident_id)) = (
                val.get("partnerFirmId").and_then(Value::as_str),
                val.get("staffId").and_then(Value::as_str),
                val.get("staffIdentityId").and_then(Value::as_str),
            ) else {
                cache.set_subscription_healthy(false);
                ws_hub.notify_partner_invalidation();
                return;
            };
            let new_se = val
                .get("newStaffEpoch")
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let new_ae = val
                .get("newAssignmentEpoch")
                .and_then(Value::as_i64)
                .unwrap_or(1);
            let rev_id = val
                .get("revocationId")
                .and_then(Value::as_str)
                .unwrap_or("prv_notify")
                .to_owned();
            let rec = StaffRevocationRecord {
                revocation_id: rev_id,
                partner_firm_id: firm_id.to_owned(),
                staff_id: staff_id.to_owned(),
                staff_identity_id: ident_id.to_owned(),
                new_staff_epoch: new_se,
                new_assignment_epoch: new_ae,
                revoked_at_ms: now_ms,
            };
            cache.apply_revocation(&rec, now_ms);
            if let Ok(actor_id) = ActorId::parse(ident_id) {
                ws_hub.bump_staff_epoch(&actor_id, u64::try_from(new_se.max(1)).unwrap_or(1));
            } else {
                ws_hub.notify_partner_invalidation();
            }
        }
        Some("firm_epoch") => {
            if let (Some(firm_id), Some(new_se)) = (
                val.get("partnerFirmId").and_then(Value::as_str),
                val.get("newStaffEpoch").and_then(Value::as_i64),
            ) {
                cache.apply_firm_epoch_bump(firm_id, new_se, now_ms);
                ws_hub.notify_partner_invalidation();
            } else {
                cache.set_subscription_healthy(false);
                ws_hub.notify_partner_invalidation();
            }
        }
        Some("handover") => {
            if let (Some(firm_id), Some(org_id), Some(new_ep)) = (
                val.get("partnerFirmId").and_then(Value::as_str),
                val.get("orgId").and_then(Value::as_str),
                val.get("newEngagementEpoch").and_then(Value::as_i64),
            ) {
                cache.apply_handover(firm_id, org_id, new_ep, now_ms);
                ws_hub.notify_partner_invalidation();
            } else {
                cache.set_subscription_healthy(false);
                ws_hub.notify_partner_invalidation();
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_invalidation_payload_degrades_subscription_health_and_notifies_ws() {
        let cache = PartnerStaffEpochCache::new(500);
        let hub = WsIntentHub::new(16, CancellationToken::new());
        let mut rx = hub.subscribe_epoch_rev();

        cache.set_subscription_healthy(true);
        apply_invalidation_payload("not-json", &cache, &hub);
        assert!(!cache.is_subscription_healthy());
        assert!(rx.has_changed().unwrap_or(false));
        let _ = rx.borrow_and_update();

        cache.set_subscription_healthy(true);
        apply_invalidation_payload(
            r#"{"kind":"handover","partnerFirmId":"prt_1"}"#,
            &cache,
            &hub,
        );
        assert!(!cache.is_subscription_healthy());
        assert!(rx.has_changed().unwrap_or(false));
        let _ = rx.borrow_and_update();

        cache.set_subscription_healthy(true);
        apply_invalidation_payload(
            r#"{"kind":"staff_revoke","partnerFirmId":"prt_1"}"#,
            &cache,
            &hub,
        );
        assert!(!cache.is_subscription_healthy());
        assert!(rx.has_changed().unwrap_or(false));
        let _ = rx.borrow_and_update();

        cache.set_subscription_healthy(true);
        apply_invalidation_payload(
            r#"{"kind":"firm_epoch","partnerFirmId":"prt_1"}"#,
            &cache,
            &hub,
        );
        assert!(!cache.is_subscription_healthy());
        assert!(rx.has_changed().unwrap_or(false));
    }
}
