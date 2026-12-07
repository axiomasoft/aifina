//! Sub-second (`< 1s`) cascading revocation across 500+ tenant databases (`staff_epoch_revoker.rs`).
//!
//! - Atomic CP increment of `cp_partner_firm.staff_epoch`, `cp_partner_staff.assignment_epoch`,
//!   `cp_partner_staff.status`, pool deactivation, and `cp_partner_staff_revocation_log` in one TX.
//! - Post-commit signal to in-memory `PartnerStaffEpochCache` (`max_staleness <= 500ms`) +
//!   lossless `tokio::sync::watch` wakeup for active WS sessions (`4001/1008`).
//! - Zero SQL fan-out across tenant pods.

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use aifina_ports::BoxFuture;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::PartnerError;
use crate::conveyor::ConveyorRole;

/// Maximum permitted cache staleness (`500 ms`) before forcing an authoritative CP re-read.
pub const MAX_CACHE_STALENESS_MS: i64 = 500;

/// Live authoritative partner epochs and pool binding read from Control Plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LivePartnerEpochs {
    /// Partner firm ID.
    pub partner_firm_id: String,
    /// Staff record ID (`pst_...`).
    pub staff_id: String,
    /// Staff identity ID (`usr_...`).
    pub staff_identity_id: String,
    /// Target client organization ID (`org_...`).
    pub org_id: String,
    /// `cp_partner_firm.staff_epoch`.
    pub staff_epoch: i64,
    /// `cp_partner_firm.status`.
    pub firm_status: String,
    /// `cp_partner_staff.assignment_epoch`.
    pub assignment_epoch: i64,
    /// `cp_partner_staff.status`.
    pub staff_status: String,
    /// `cp_partner_client_grant.engagement_epoch`.
    pub engagement_epoch: i64,
    /// `cp_partner_client_grant.status`.
    pub grant_status: String,
    /// Active `cp_partner_pool_assignment.conveyor_role` for `(firm, staff, org)`.
    pub active_lane_role: Option<ConveyorRole>,
    /// `cp_partner_pool_assignment.is_active`.
    pub pool_assignment_active: bool,
    /// `cp_partner_pool_assignment.assignment_epoch`.
    pub pool_assignment_epoch: Option<i64>,
    /// `cp_partner_pool_assignment.engagement_epoch`.
    pub pool_engagement_epoch: Option<i64>,
}

impl LivePartnerEpochs {
    /// Validates that the firm, staff, grant, and exact pool/lane assignment are `ACTIVE`
    /// and all three epochs match the presented session/assertion epochs.
    pub fn validate_against(
        &self,
        expected_staff_epoch: i64,
        expected_assignment_epoch: i64,
        expected_engagement_epoch: i64,
        expected_lane: Option<ConveyorRole>,
    ) -> Result<(), PartnerError> {
        if self.firm_status != "ACTIVE"
            || self.staff_status != "ACTIVE"
            || self.grant_status != "ACTIVE"
        {
            return Err(PartnerError::Revoked(format!(
                "partner binding revoked (firm={}, staff={}, grant={})",
                self.firm_status, self.staff_status, self.grant_status
            )));
        }
        if !self.pool_assignment_active {
            return Err(PartnerError::Revoked(format!(
                "no active pool assignment for staff `{}` on org `{}`",
                self.staff_identity_id, self.org_id
            )));
        }
        if let Some(lane) = expected_lane
            && self.active_lane_role != Some(lane)
        {
            return Err(PartnerError::LanePermissionDenied(format!(
                "active pool lane {:?} does not match asserted lane `{}`",
                self.active_lane_role.map(ConveyorRole::as_str),
                lane.as_str()
            )));
        }
        if expected_staff_epoch != self.staff_epoch {
            return Err(PartnerError::Revoked(format!(
                "stale staff_epoch {expected_staff_epoch} != authoritative {}",
                self.staff_epoch
            )));
        }
        if expected_assignment_epoch != self.assignment_epoch {
            return Err(PartnerError::Revoked(format!(
                "stale assignment_epoch {expected_assignment_epoch} != authoritative {}",
                self.assignment_epoch
            )));
        }
        if expected_engagement_epoch != self.engagement_epoch {
            return Err(PartnerError::Revoked(format!(
                "stale engagement_epoch {expected_engagement_epoch} != authoritative {}",
                self.engagement_epoch
            )));
        }
        if let Some(pool_assign_ep) = self.pool_assignment_epoch
            && expected_assignment_epoch != pool_assign_ep
        {
            return Err(PartnerError::Revoked(format!(
                "stale pool assignment_epoch {expected_assignment_epoch} != {pool_assign_ep}"
            )));
        }
        if let Some(pool_eng_ep) = self.pool_engagement_epoch
            && expected_engagement_epoch != pool_eng_ep
        {
            return Err(PartnerError::Revoked(format!(
                "stale pool engagement_epoch {expected_engagement_epoch} != {pool_eng_ep}"
            )));
        }
        Ok(())
    }
}

/// Durable revocation record returned by atomic CP `revoke_staff_instant`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StaffRevocationRecord {
    /// Revocation log ID (`prv_...`).
    pub revocation_id: String,
    /// Partner firm ID.
    pub partner_firm_id: String,
    /// Staff record ID (`pst_...`).
    pub staff_id: String,
    /// Staff identity ID (`usr_...`).
    pub staff_identity_id: String,
    /// New `cp_partner_firm.staff_epoch` after atomic increment.
    pub new_staff_epoch: i64,
    /// New `cp_partner_staff.assignment_epoch` after atomic increment.
    pub new_assignment_epoch: i64,
    /// Server-side revocation timestamp (Unix ms).
    pub revoked_at_ms: i64,
}

/// Startup revision snapshot loaded before server readiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustedStaffRevision {
    /// Partner firm ID.
    pub partner_firm_id: String,
    /// Staff identity ID.
    pub staff_identity_id: String,
    /// Current `staff_epoch`.
    pub staff_epoch: i64,
    /// Current `assignment_epoch`.
    pub assignment_epoch: i64,
    /// Current `cp_partner_staff.status`.
    pub status: String,
}

/// Outbound port for Control Plane partner epoch persistence and atomic revocation.
pub trait PartnerEpochRepository: Send + Sync {
    /// Atomically updates `cp_partner_staff.status`, increments `assignment_epoch` and
    /// `cp_partner_firm.staff_epoch`, deactivates pool assignments, and records revocation log.
    fn revoke_staff_instant<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_id: &'a str,
        revoked_by: &'a str,
        reason: &'a str,
    ) -> BoxFuture<'a, Result<StaffRevocationRecord, PartnerError>>;

    /// Reads live authoritative epochs and active pool/lane binding from Control Plane.
    fn get_live_epochs<'a>(
        &'a self,
        partner_firm_id: &'a str,
        staff_identity_id: &'a str,
        org_id: &'a str,
    ) -> BoxFuture<'a, Result<Option<LivePartnerEpochs>, PartnerError>>;

    /// Loads trusted epoch revisions from Control Plane during boot before readiness.
    fn load_trusted_revision<'a>(
        &'a self,
    ) -> BoxFuture<'a, Result<Vec<TrustedStaffRevision>, PartnerError>>;
}

#[derive(Debug, Clone)]
struct CachedStaffEntry {
    staff_epoch: i64,
    assignment_epoch: i64,
    status: String,
    observed_at_ms: i64,
}

/// Bounded-staleness (`<= 500ms`) in-memory ring/cache of partner staff epochs with lossless
/// `watch` revocation notification for all workers and active WS sessions.
pub struct PartnerStaffEpochCache {
    max_staleness_ms: i64,
    entries: RwLock<HashMap<(String, String), CachedStaffEntry>>,
    revocation_tx: watch::Sender<u64>,
    subscription_healthy: RwLock<bool>,
}

impl PartnerStaffEpochCache {
    /// Creates a new epoch cache with `max_staleness_ms` clamped to `1..=500`.
    #[must_use]
    pub fn new(max_staleness_ms: i64) -> Self {
        let clamped = max_staleness_ms.clamp(1, MAX_CACHE_STALENESS_MS);
        let (revocation_tx, _) = watch::channel(0u64);
        Self {
            max_staleness_ms: clamped,
            entries: RwLock::new(HashMap::new()),
            revocation_tx,
            subscription_healthy: RwLock::new(true),
        }
    }

    /// Returns the configured maximum staleness in milliseconds (`<= 500`).
    #[must_use]
    pub const fn max_staleness_ms(&self) -> i64 {
        self.max_staleness_ms
    }

    /// Subscribes to lossless revocation notifications BEFORE checking live epochs.
    #[must_use]
    pub fn subscribe_revocations(&self) -> watch::Receiver<u64> {
        self.revocation_tx.subscribe()
    }

    /// Marks the cross-replica invalidation subscription as healthy or disconnected.
    pub fn set_subscription_healthy(&self, healthy: bool) {
        if let Ok(mut g) = self.subscription_healthy.write() {
            *g = healthy;
        }
        if !healthy {
            self.revocation_tx.send_modify(|v| *v = v.wrapping_add(1));
        }
    }

    /// Returns whether the invalidation subscription is currently healthy.
    #[must_use]
    pub fn is_subscription_healthy(&self) -> bool {
        self.subscription_healthy.read().is_ok_and(|g| *g)
    }

    /// Loads trusted revisions on startup before readiness.
    pub fn seed_trusted_revision(&self, revisions: Vec<TrustedStaffRevision>, now_ms: i64) {
        if let Ok(mut guard) = self.entries.write() {
            for rev in revisions {
                guard.insert(
                    (rev.partner_firm_id, rev.staff_identity_id),
                    CachedStaffEntry {
                        staff_epoch: rev.staff_epoch,
                        assignment_epoch: rev.assignment_epoch,
                        status: rev.status,
                        observed_at_ms: now_ms,
                    },
                );
            }
        }
    }

    /// Records a fresh observation from Control Plane.
    pub fn record_observation(
        &self,
        partner_firm_id: &str,
        staff_identity_id: &str,
        staff_epoch: i64,
        assignment_epoch: i64,
        status: &str,
        now_ms: i64,
    ) {
        if let Ok(mut guard) = self.entries.write() {
            guard.insert(
                (partner_firm_id.to_owned(), staff_identity_id.to_owned()),
                CachedStaffEntry {
                    staff_epoch,
                    assignment_epoch,
                    status: status.to_owned(),
                    observed_at_ms: now_ms,
                },
            );
        }
    }

    /// Applies an authoritative post-commit revocation signal and wakes all watchers.
    pub fn apply_revocation(&self, rec: &StaffRevocationRecord, now_ms: i64) {
        if let Ok(mut guard) = self.entries.write() {
            // Update all staff entries for this firm with the new firm-wide staff_epoch,
            // and mark the target staff member TERMINATED.
            for ((firm_id, ident_id), entry) in guard.iter_mut() {
                if firm_id == &rec.partner_firm_id {
                    if rec.new_staff_epoch > entry.staff_epoch {
                        entry.staff_epoch = rec.new_staff_epoch;
                    }
                    if ident_id == &rec.staff_identity_id {
                        entry.status = "TERMINATED".to_owned();
                        if rec.new_assignment_epoch > entry.assignment_epoch {
                            entry.assignment_epoch = rec.new_assignment_epoch;
                        }
                    }
                    entry.observed_at_ms = now_ms;
                }
            }
            guard.insert(
                (rec.partner_firm_id.clone(), rec.staff_identity_id.clone()),
                CachedStaffEntry {
                    staff_epoch: rec.new_staff_epoch,
                    assignment_epoch: rec.new_assignment_epoch,
                    status: "TERMINATED".to_owned(),
                    observed_at_ms: now_ms,
                },
            );
        }
        self.revocation_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Checks cached freshness: returns `Some(Ok(()))` ONLY if healthy subscription,
    /// `now_ms - observed_at_ms <= max_staleness_ms`, `status == "ACTIVE"`, and epochs match;
    /// returns `Some(Err(Revoked))` if definitively revoked; returns `None` if stale/missing
    /// so caller must re-read Control Plane (failing closed if CP is unreachable).
    #[must_use]
    pub fn check_cached_fresh(
        &self,
        partner_firm_id: &str,
        staff_identity_id: &str,
        staff_epoch: i64,
        assignment_epoch: i64,
        now_ms: i64,
    ) -> Option<Result<(), PartnerError>> {
        if !self.is_subscription_healthy() {
            return None;
        }
        let guard = self.entries.read().ok()?;
        let entry = guard.get(&(partner_firm_id.to_owned(), staff_identity_id.to_owned()))?;
        if entry.status != "ACTIVE" {
            return Some(Err(PartnerError::Revoked(format!(
                "staff `{staff_identity_id}` status `{}` in cache",
                entry.status
            ))));
        }
        if staff_epoch != entry.staff_epoch || assignment_epoch != entry.assignment_epoch {
            return Some(Err(PartnerError::Revoked(format!(
                "cached epoch mismatch: asserted ({staff_epoch}, {assignment_epoch}) != live ({}, {})",
                entry.staff_epoch, entry.assignment_epoch
            ))));
        }
        if now_ms.saturating_sub(entry.observed_at_ms) > self.max_staleness_ms {
            return None;
        }
        Some(Ok(()))
    }
}

/// Application service coordinating atomic CP revocation and cache/WS notification.
pub struct StaffEpochRevoker<R: PartnerEpochRepository> {
    repo: Arc<R>,
    cache: Arc<PartnerStaffEpochCache>,
}

impl<R: PartnerEpochRepository> StaffEpochRevoker<R> {
    /// Creates a new revoker over a real [`PartnerEpochRepository`] and [`PartnerStaffEpochCache`].
    #[must_use]
    pub fn new(repo: Arc<R>, cache: Arc<PartnerStaffEpochCache>) -> Self {
        Self { repo, cache }
    }

    /// Loads trusted revision from CP into cache before server readiness.
    pub async fn warmup_before_readiness(&self, now_ms: i64) -> Result<usize, PartnerError> {
        let rows = self.repo.load_trusted_revision().await?;
        let count = rows.len();
        self.cache.seed_trusted_revision(rows, now_ms);
        Ok(count)
    }

    /// Atomically revokes a partner staff member in CP and immediately invalidates cache & WS.
    pub async fn revoke_instant(
        &self,
        partner_firm_id: &str,
        staff_id: &str,
        revoked_by: &str,
        reason: &str,
        now_ms: i64,
    ) -> Result<StaffRevocationRecord, PartnerError> {
        let rec = self
            .repo
            .revoke_staff_instant(partner_firm_id, staff_id, revoked_by, reason)
            .await?;
        self.cache.apply_revocation(&rec, now_ms);
        Ok(rec)
    }
}
