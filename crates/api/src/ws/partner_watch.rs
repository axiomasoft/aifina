//! Cross-replica partner mandate revocation watcher, 500 ms signal-loss deadline, and
//! deterministic WebSocket race barriers (`P2.7 §3.8 / §4.5`).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aifina_core::ActorId;
use aifina_partners::conveyor::ConveyorRole;
use aifina_partners::staff_epoch_revoker::{
    MAX_CACHE_STALENESS_MS, PartnerEpochRepository as _, PartnerStaffEpochCache,
};
use aifina_store_pg::PgPartnerEpochRepository;
use tokio::sync::{Notify, watch};

use super::{WsIntentHub, WsTicketRecord};

/// Maximum signal-loss deadline (`500 ms`) before CP re-read / fail-closed disconnect (`§3.8`).
pub const WS_SIGNAL_LOSS_DEADLINE_MS: u64 = 500;
/// Bounded WebSocket close-frame flush timeout (`400 ms`) keeping total close strictly `< 1 s`.
pub const WS_MAX_CLOSE_BUDGET_MS: u64 = 400;
/// Timeout for a live Control-Plane re-verification query inside an active WS session (`400 ms`).
const WS_CP_RECHECK_TIMEOUT_MS: u64 = 400;

/// Partner mandate metadata bound into [`WsTicketRecord`] at ticket issuance time.
#[derive(Debug, Clone)]
pub struct WsPartnerMandate {
    /// Owning partner firm (`pf_...`).
    pub partner_firm_id: String,
    /// `staff_epoch` bound into the ticket/assertion.
    pub staff_epoch: i64,
    /// `assignment_epoch` bound into the ticket/assertion.
    pub assignment_epoch: i64,
    /// `engagement_epoch` bound into the ticket/assertion.
    pub engagement_epoch: i64,
    /// Active conveyor lane role (if bound).
    pub lane_role: Option<ConveyorRole>,
    /// Optional PureEdDSA assertion expiry (`expires_at`, Unix seconds).
    pub assertion_expires_at_secs: Option<i64>,
}

/// Optional deterministic synchronization barriers for testing the 3 WS revocation races (`§4.5`).
#[derive(Default)]
pub struct WsRaceBarriers {
    /// Signalled right before subscribing to invalidation watches during HTTP upgrade.
    pub before_subscribe_reached: Option<Arc<Notify>>,
    /// Awaited before subscribing to invalidation watches during HTTP upgrade.
    pub before_subscribe_release: Option<Arc<Notify>>,
    /// Signalled after subscribing to invalidation watches, right before the final epoch check.
    pub between_subscribe_and_check_reached: Option<Arc<Notify>>,
    /// Awaited before executing the final epoch check during HTTP upgrade.
    pub between_subscribe_and_check_release: Option<Arc<Notify>>,
    /// Zero-based backlog replay item index at which `send_text_checking_revocation` stalls.
    pub replay_send_block_at_index: Option<usize>,
    /// Signalled once the replay send reaches `replay_send_block_at_index`.
    pub replay_send_reached: Option<Arc<Notify>>,
    /// Awaited by the stalled send arm (normally preempted by `wait_until_session_revoked`).
    pub replay_send_release: Option<Arc<Notify>>,
}

/// Shared revocation verification context carried from HTTP upgrade into `drive_ws_session`.
#[derive(Clone)]
pub struct WsRevocationContext {
    /// Owning WebSocket hub.
    pub hub: Arc<WsIntentHub>,
    /// Local replica `staff_epoch` lookup.
    pub check_local_epoch: Arc<dyn Fn(&ActorId) -> u64 + Send + Sync>,
    /// Server clock function (Unix seconds).
    pub clock_fn: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// Replica-local partner epoch cache driven by PG `LISTEN/NOTIFY`.
    pub partner_epoch_cache: Option<Arc<PartnerStaffEpochCache>>,
    /// Authoritative Control-Plane PG epoch repository.
    pub partner_epoch_repo: Option<Arc<PgPartnerEpochRepository>>,
    /// Optional test flag simulating paused invalidation signal delivery.
    pub partner_signal_delivery_paused: Option<Arc<AtomicBool>>,
    /// Distributed `(generation, counter)` auth epoch cache (`policy_epoch` & `staff_epoch`).
    pub auth_epochs: Option<Arc<crate::router::bff_auth::DistributedAuthEpochCache>>,
}

impl WsRevocationContext {
    fn is_signal_paused(&self) -> bool {
        self.partner_signal_delivery_paused
            .as_ref()
            .is_some_and(|f| f.load(Ordering::Acquire))
    }
}

/// Evaluates whether the WebSocket ticket/session is revoked across local state, replica invalidation
/// cache, assertion TTL, Control-Plane 3-epoch truth, and transitive CP delegations.
///
/// Fails closed (returns `true`) whenever a partner mandate cannot be confirmed against CP.
pub async fn is_session_revoked_live(rctx: &WsRevocationContext, rec: &WsTicketRecord) -> bool {
    if let (Some(ep), Some((pol, stf))) = (&rctx.auth_epochs, rec.distributed_epochs) {
        let p = ep.verify_epoch("policy", rec.org_id.as_str(), pol).await;
        let f = ep.verify_epoch("staff", rec.actor_id.as_str(), stf).await;
        if p.is_err() || f.is_err() {
            return true;
        }
    } else if (rctx.check_local_epoch)(&rec.actor_id) > rec.staff_epoch
        || rctx.hub.recorded_staff_epoch(&rec.actor_id) > rec.staff_epoch
    {
        return true;
    }

    let now_secs = (rctx.clock_fn)();
    let now_ms = jiff::Timestamp::now().as_millisecond();

    if let Some(ref mandate) = rec.partner_mandate {
        if let Some(exp) = mandate.assertion_expires_at_secs
            && now_secs >= exp
        {
            return true;
        }
        let mut cache_fresh_valid = false;
        if let Some(ref cache) = rctx.partner_epoch_cache {
            if cache
                .check_known_revoked(
                    &mandate.partner_firm_id,
                    rec.actor_id.as_str(),
                    rec.org_id.as_str(),
                    mandate.staff_epoch,
                    mandate.assignment_epoch,
                    mandate.engagement_epoch,
                    mandate.lane_role,
                )
                .is_some()
            {
                return true;
            }
            if !rctx.is_signal_paused() {
                match cache.check_cached_fresh(
                    &mandate.partner_firm_id,
                    rec.actor_id.as_str(),
                    rec.org_id.as_str(),
                    mandate.staff_epoch,
                    mandate.assignment_epoch,
                    mandate.engagement_epoch,
                    mandate.lane_role,
                    now_ms,
                ) {
                    Some(Err(_)) => return true,
                    Some(Ok(())) => cache_fresh_valid = true,
                    None => {}
                }
            }
        }

        if !cache_fresh_valid {
            let Some(ref repo) = rctx.partner_epoch_repo else {
                return true;
            };
            let cp_res = tokio::time::timeout(
                Duration::from_millis(WS_CP_RECHECK_TIMEOUT_MS),
                repo.get_live_epochs(
                    &mandate.partner_firm_id,
                    rec.actor_id.as_str(),
                    rec.org_id.as_str(),
                ),
            )
            .await;
            let Ok(Ok(Some(live))) = cp_res else {
                return true;
            };
            if live
                .validate_against(
                    mandate.staff_epoch,
                    mandate.assignment_epoch,
                    mandate.engagement_epoch,
                    mandate.lane_role,
                )
                .is_err()
            {
                return true;
            }
            if let Some(ref cache) = rctx.partner_epoch_cache {
                cache.record_live_observation(&live, now_ms);
            }
        }
    }

    if let Some(ref repo) = rctx.partner_epoch_repo {
        let del_res = tokio::time::timeout(
            Duration::from_millis(WS_CP_RECHECK_TIMEOUT_MS),
            repo.validate_cp_delegations_for_actor(rec.org_id.as_str(), rec.actor_id.as_str()),
        )
        .await;
        match del_res {
            Ok(Ok(_)) => {}
            _ => return true,
        }
    }

    false
}

fn next_recheck_delay(rctx: &WsRevocationContext, rec: &WsTicketRecord) -> Option<Duration> {
    let now_secs = (rctx.clock_fn)();
    let mut best_ms: Option<u64> = None;

    if let Some(ref mandate) = rec.partner_mandate {
        if let Some(exp) = mandate.assertion_expires_at_secs {
            let rem_secs = exp.saturating_sub(now_secs).max(0);
            let rem_ms = u64::try_from(rem_secs).unwrap_or(0).saturating_mul(1000);
            best_ms = Some(best_ms.map_or(rem_ms, |b| b.min(rem_ms)));
        }
        let unhealthy = rctx.is_signal_paused()
            || rctx
                .partner_epoch_cache
                .as_ref()
                .is_some_and(|c| !c.is_subscription_healthy());
        let poll_ms = if unhealthy {
            150
        } else {
            u64::try_from(MAX_CACHE_STALENESS_MS.saturating_sub(50).max(100)).unwrap_or(450)
        };
        best_ms = Some(best_ms.map_or(poll_ms, |b| b.min(poll_ms)));
    } else if rctx.partner_epoch_repo.is_some() {
        let poll_ms = if rctx.is_signal_paused() { 150 } else { 450 };
        best_ms = Some(best_ms.map_or(poll_ms, |b| b.min(poll_ms)));
    }

    best_ms.map(Duration::from_millis)
}

/// Suspends until the WebSocket session is revoked via local epoch bump, PG `NOTIFY` partner
/// invalidation, assertion expiry, or the `<= 500 ms` signal-loss CP re-read deadline.
pub async fn wait_until_session_revoked(
    rctx: &WsRevocationContext,
    rec: &WsTicketRecord,
    epoch_rev_rx: &mut watch::Receiver<u64>,
    partner_rev_rx: &mut Option<watch::Receiver<u64>>,
) {
    loop {
        if is_session_revoked_live(rctx, rec).await {
            return;
        }
        let delay = next_recheck_delay(rctx, rec);
        tokio::select! {
            biased;
            res = epoch_rev_rx.changed() => {
                if res.is_err() {
                    return;
                }
            }
            res = async {
                if let Some(rx) = partner_rev_rx.as_mut() {
                    rx.changed().await
                } else {
                    std::future::pending().await
                }
            } => {
                if res.is_err() {
                    return;
                }
            }
            _ = async {
                if let Some(d) = delay {
                    tokio::time::sleep(d).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
}
