//! Atomic PostgreSQL direct `.axlic` handover issuance, single-worker lease claim,
//! persisted grace-boundary evidence (`partner.handover.v2` wire-compatible), and
//! crash-recovery reconciliation for `PgPartnerHandoverRepository`.

use aifina_licensing::{TrustedKeyRing, parse_and_verify_axlic, parse_iso_utc_epoch_secs};
use aifina_partners::PartnerError;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use super::handover::PgPartnerHandoverRepository;

/// Grace basis status when subscription is active and 14-day `GRACE_FULL` basis is recorded.
pub const GRACE_BASIS_GRANTED: &str = "GRANTED";
/// Grace basis status when subscription was disabled before handover (E60 / Z102).
pub const GRACE_BASIS_SUSPENDED_NO_BASIS: &str = "SUSPENDED_NO_BASIS";
/// Grace basis status when term verification hold is required before issuing direct access.
pub const GRACE_BASIS_HOLD_VERIFY_TERM: &str = "HOLD_VERIFY_TERM";

/// Persisted handover grace-boundary and direct-license evidence read from PostgreSQL.
///
/// The first five `camelCase` fields match `partner.handover.v2` `HandoverGraceEvidence` 1:1.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PgHandoverGraceEvidence {
    /// Confirmed grace expiry boundary (Unix seconds UTC) recorded at the handover commit boundary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grace_until_secs: Option<i64>,
    /// Confirmed handover basis start timestamp (Unix seconds UTC).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_started_at_secs: Option<i64>,
    /// Persisted canonical RFC 8785 JCS of the issued direct `.axlic` envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_axlic_jcs: Option<String>,
    /// Optional confirmed paid-through boundary (Unix seconds UTC) from the subscription/E34 basis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paid_through_secs: Option<i64>,
    /// Last confirmed handover step (`CP_INITIATED`, `POD_REVOKE`, `KEK_REWRAP`, `DIRECT_AXLIC_ISSUE`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_confirmed_step: Option<String>,
    /// PG grace basis policy state (`GRANTED`, `SUSPENDED_NO_BASIS`, `HOLD_VERIFY_TERM`).
    pub grace_basis_status: String,
    /// Persisted `cp_partner_handover.direct_axlic_id` (if any).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_axlic_id: Option<String>,
    /// Persisted `cp_partner_handover_outbox(DIRECT_AXLIC_ISSUE).status`.
    pub outbox_step_status: String,
    /// Persisted `cp_partner_handover_outbox(DIRECT_AXLIC_ISSUE).result_jcs`.
    pub outbox_result_jcs: String,
}

/// Outcome of claiming exclusive single-worker execution for `DIRECT_AXLIC_ISSUE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectAxlicWorkerClaim {
    /// Exclusive single-worker lease acquired for `DIRECT_AXLIC_ISSUE`.
    Claimed {
        /// Worker identifier holding the active lease.
        worker_id: String,
        /// Confirmed handover decision timestamp (Unix seconds UTC).
        basis_started_at_secs: i64,
        /// Confirmed grace expiry boundary (Unix seconds UTC).
        grace_until_secs: i64,
        /// Incremented claim attempt counter.
        attempt_count: i32,
    },
    /// Handover and outbox are already atomically confirmed with a single document.
    AlreadyConfirmed {
        /// Confirmed direct `.axlic` envelope identifier.
        direct_axlic_id: String,
        /// Confirmed canonical RFC 8785 JCS of the `.axlic` envelope.
        direct_axlic_jcs: String,
        /// Confirmed grace expiry boundary (Unix seconds UTC).
        grace_until_secs: i64,
    },
    /// Partial state detected (e.g. crash between saving document and marking outbox step):
    /// caller MUST verify the persisted document against issuer/basis and reconcile ONLY
    /// the missing step mark via [`PgPartnerHandoverRepository::reconcile_direct_axlic_step`].
    NeedsReconcile {
        /// Persisted direct `.axlic` envelope identifier.
        direct_axlic_id: String,
        /// Persisted canonical RFC 8785 JCS of the `.axlic` envelope.
        direct_axlic_jcs: String,
        /// Confirmed grace expiry boundary (Unix seconds UTC).
        grace_until_secs: i64,
        /// Last confirmed step prior to reconciliation.
        last_confirmed_step: String,
    },
}

/// Outcome of atomically committing or reconciling a direct `.axlic` handover result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DirectAxlicCommitOutcome {
    /// Freshly committed document, reference, and outbox completion atomically.
    Committed,
    /// Identical confirmed document already persisted in both handover and outbox (no-op).
    AlreadyConfirmed,
    /// Recovered ONLY the missing outbox/status completion mark for an identical persisted document.
    RecoveredMissingOutboxMark,
}

/// Snapshot of locked handover + outbox columns used for pure state classification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DirectAxlicPersistedState {
    pub handover_id: String,
    pub pod_revoked: bool,
    pub kek_rewrapped: bool,
    pub handover_status: String,
    pub grace_basis_status: String,
    pub direct_axlic_id: Option<String>,
    pub direct_axlic_jcs: Option<String>,
    pub outbox_status: String,
    pub outbox_result_jcs: String,
}

/// Action decided by [`classify_direct_axlic_commit`] without touching I/O.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DirectAxlicCommitAction {
    CommitFresh,
    NoOpAlreadyConfirmed,
    RecoverMissingOutboxMark,
}

pub(crate) fn compute_last_confirmed_step(state: &DirectAxlicPersistedState) -> &'static str {
    let fully_confirmed = state.handover_status == "COMPLETED"
        && state.outbox_status == "COMPLETED"
        && matches!(
            (&state.direct_axlic_id, &state.direct_axlic_jcs),
            (Some(_), Some(jcs)) if jcs == &state.outbox_result_jcs
        );
    if fully_confirmed {
        "DIRECT_AXLIC_ISSUE"
    } else if state.kek_rewrapped {
        "KEK_REWRAP"
    } else if state.pod_revoked {
        "POD_REVOKE"
    } else {
        "CP_INITIATED"
    }
}

pub(crate) fn resolve_consistent_grace_secs(
    handover_id: &str,
    grace_basis_status: &str,
    handover_grace_secs: Option<i64>,
    grant_grace_secs: Option<i64>,
    last_step: &str,
) -> Result<Option<i64>, PartnerError> {
    if grace_basis_status == GRACE_BASIS_SUSPENDED_NO_BASIS {
        if handover_grace_secs.is_some() || grant_grace_secs.is_some() {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "Проверить срок: suspended handover `{handover_id}` unexpectedly has grace boundary; last_confirmed_step={last_step}"
            )));
        }
        return Ok(None);
    }
    match (handover_grace_secs, grant_grace_secs) {
        (Some(h), Some(g)) if h != g => Err(PartnerError::StaleEngagementConflict(format!(
            "Проверить срок: grace_until mismatch for handover `{handover_id}` (handover={h}, grant={g}); last_confirmed_step={last_step}"
        ))),
        (Some(h), _) => Ok(Some(h)),
        (None, Some(g)) => Ok(Some(g)),
        (None, None) => Ok(None),
    }
}

pub(crate) fn classify_direct_axlic_commit(
    state: &DirectAxlicPersistedState,
    incoming_id: &str,
    incoming_jcs: &str,
) -> Result<DirectAxlicCommitAction, PartnerError> {
    let last_step = compute_last_confirmed_step(state);

    if state.grace_basis_status != GRACE_BASIS_GRANTED {
        if state.grace_basis_status == GRACE_BASIS_HOLD_VERIFY_TERM {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "Проверить срок: handover `{}` is held for term verification ({}); last_confirmed_step={last_step}",
                state.handover_id, state.grace_basis_status
            )));
        }
        return Err(PartnerError::HandoverRejected(format!(
            "subscription disabled before handover ({}): refusing to open GRACE_FULL write access without agreed basis; archive access (Z94) remains separate; handover_id={}; last_confirmed_step={last_step}",
            state.grace_basis_status, state.handover_id
        )));
    }

    match (&state.direct_axlic_id, &state.direct_axlic_jcs) {
        (None, None) => {
            if state.handover_status != "INITIATED" || state.outbox_status != "PENDING" {
                return Err(PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: partial handover `{}` marked {} / outbox {} without persisted direct_axlic document; last_confirmed_step={last_step}",
                    state.handover_id, state.handover_status, state.outbox_status
                )));
            }
            Ok(DirectAxlicCommitAction::CommitFresh)
        }
        (Some(existing_id), Some(existing_jcs)) => {
            if existing_id != incoming_id || existing_jcs != incoming_jcs {
                return Err(PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: handover `{}` already bound to direct_axlic `{existing_id}`, refusing to overwrite with `{incoming_id}`; last_confirmed_step={last_step}",
                    state.handover_id
                )));
            }
            if state.outbox_status == "COMPLETED" {
                if state.outbox_result_jcs != existing_jcs.as_str() {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "Проверить срок: handover `{}` outbox result_jcs diverges from persisted direct_axlic `{existing_id}`; last_confirmed_step={last_step}",
                        state.handover_id
                    )));
                }
                if state.handover_status == "COMPLETED" {
                    Ok(DirectAxlicCommitAction::NoOpAlreadyConfirmed)
                } else {
                    Ok(DirectAxlicCommitAction::RecoverMissingOutboxMark)
                }
            } else {
                Ok(DirectAxlicCommitAction::RecoverMissingOutboxMark)
            }
        }
        (Some(existing_id), None) => Err(PartnerError::StaleEngagementConflict(format!(
            "Проверить срок: partial handover `{}` has direct_axlic_id `{existing_id}` without persisted document JCS; refusing overwrite; last_confirmed_step={last_step}",
            state.handover_id
        ))),
        (None, Some(_)) => Err(PartnerError::StaleEngagementConflict(format!(
            "Проверить срок: partial handover `{}` has direct_axlic_jcs without direct_axlic_id; refusing overwrite; last_confirmed_step={last_step}",
            state.handover_id
        ))),
    }
}

/// Validates single-worker lease ownership for [`DirectAxlicCommitAction::CommitFresh`].
pub(crate) fn check_worker_lease_for_fresh_commit(
    handover_id: &str,
    worker_id: Option<&str>,
    claimed_by: Option<&str>,
    last_step: &str,
) -> Result<(), PartnerError> {
    match (worker_id, claimed_by) {
        (Some(w), Some(holder)) if w == holder => Ok(()),
        (Some(w), Some(holder)) => Err(PartnerError::StaleEngagementConflict(format!(
            "DIRECT_AXLIC_ISSUE for handover `{handover_id}` is leased to worker `{holder}`, not `{w}`; last_confirmed_step={last_step}"
        ))),
        (None, Some(holder)) => Err(PartnerError::StaleEngagementConflict(format!(
            "DIRECT_AXLIC_ISSUE for handover `{handover_id}` has active lease held by worker `{holder}`; refusing unleased commit; last_confirmed_step={last_step}"
        ))),
        (Some(w), None) => Err(PartnerError::StaleEngagementConflict(format!(
            "DIRECT_AXLIC_ISSUE for handover `{handover_id}` has no active lease; refusing commit by unclaimed worker `{w}`; last_confirmed_step={last_step}"
        ))),
        (None, None) => Ok(()),
    }
}

/// Pure validation for the recovery path (`reconcile_direct_axlic_step`):
/// verifies `account_id` ownership and forbids fresh writes (`CommitFresh`),
/// permitting ONLY `RecoverMissingOutboxMark` or `NoOpAlreadyConfirmed`.
pub(crate) fn validate_reconcile_direct_axlic(
    state: &DirectAxlicPersistedState,
    expected_tenant_account_id: &str,
    verified_account_id: &str,
    incoming_id: &str,
    incoming_jcs: &str,
) -> Result<DirectAxlicCommitAction, PartnerError> {
    let last_step = compute_last_confirmed_step(state);
    if verified_account_id != expected_tenant_account_id {
        return Err(PartnerError::StaleEngagementConflict(format!(
            "Проверить срок: direct_axlic account_id `{verified_account_id}` != handover tenant_account_id `{expected_tenant_account_id}` for handover `{}`; last_confirmed_step={last_step}",
            state.handover_id
        )));
    }
    let action = classify_direct_axlic_commit(state, incoming_id, incoming_jcs)?;
    if action == DirectAxlicCommitAction::CommitFresh {
        return Err(PartnerError::StaleEngagementConflict(format!(
            "Проверить срок: reconcile_direct_axlic_step requires an already-persisted direct_axlic document for handover `{}`, refusing fresh commit; last_confirmed_step={last_step}",
            state.handover_id
        )));
    }
    Ok(action)
}

impl PgPartnerHandoverRepository {
    /// Reads persisted handover grace-boundary and direct-license evidence from PostgreSQL,
    /// cross-checking `cp_partner_handover.grace_until_at` against
    /// `cp_partner_client_grant.handover_grace_until`.
    pub async fn read_handover_evidence(
        &self,
        handover_id: &str,
    ) -> Result<PgHandoverGraceEvidence, PartnerError> {
        let row = sqlx::query(
            "SELECT h.handover_id,
                    h.pod_revoked,
                    h.kek_rewrapped,
                    h.status AS handover_status,
                    h.grace_basis_status,
                    h.direct_axlic_id,
                    h.direct_axlic_jcs,
                    FLOOR(EXTRACT(EPOCH FROM h.basis_started_at))::BIGINT AS basis_started_at_secs,
                    FLOOR(EXTRACT(EPOCH FROM h.grace_until_at))::BIGINT AS handover_grace_secs,
                    FLOOR(EXTRACT(EPOCH FROM h.paid_through_at))::BIGINT AS paid_through_secs,
                    FLOOR(EXTRACT(EPOCH FROM g.handover_grace_until))::BIGINT AS grant_grace_secs,
                    o.status AS outbox_status,
                    o.result_jcs AS outbox_result_jcs
             FROM aifina_cp.cp_partner_handover h
             JOIN aifina_cp.cp_partner_client_grant g
               ON g.id = h.revoked_grant_id
             JOIN aifina_cp.cp_partner_handover_outbox o
               ON o.handover_id = h.handover_id
              AND o.new_engagement_epoch = h.new_engagement_epoch
              AND o.step_name = 'DIRECT_AXLIC_ISSUE'
             WHERE h.handover_id = $1",
        )
        .bind(handover_id)
        .fetch_optional(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("read_handover_evidence failed: {e}")))?;

        let Some(r) = row else {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{handover_id}` not found in Control Plane"
            )));
        };

        let state = DirectAxlicPersistedState {
            handover_id: r.get("handover_id"),
            pod_revoked: r.get("pod_revoked"),
            kek_rewrapped: r.get("kek_rewrapped"),
            handover_status: r.get("handover_status"),
            grace_basis_status: r.get("grace_basis_status"),
            direct_axlic_id: r.get("direct_axlic_id"),
            direct_axlic_jcs: r.get("direct_axlic_jcs"),
            outbox_status: r.get("outbox_status"),
            outbox_result_jcs: r.get("outbox_result_jcs"),
        };
        let last_step = compute_last_confirmed_step(&state);
        let grace_until_secs = resolve_consistent_grace_secs(
            &state.handover_id,
            &state.grace_basis_status,
            r.get("handover_grace_secs"),
            r.get("grant_grace_secs"),
            last_step,
        )?;

        Ok(PgHandoverGraceEvidence {
            grace_until_secs,
            basis_started_at_secs: r.get("basis_started_at_secs"),
            direct_axlic_jcs: state.direct_axlic_jcs,
            paid_through_secs: r.get("paid_through_secs"),
            last_confirmed_step: Some(last_step.to_owned()),
            grace_basis_status: state.grace_basis_status,
            direct_axlic_id: state.direct_axlic_id,
            outbox_step_status: state.outbox_status,
            outbox_result_jcs: state.outbox_result_jcs,
        })
    }

    /// Serializes direct `.axlic` issuance to a single worker per handover using row-level
    /// `FOR UPDATE` locking on `cp_partner_handover` and `cp_partner_handover_outbox`.
    pub async fn claim_direct_axlic_issue_worker(
        &self,
        handover_id: &str,
        worker_id: &str,
        now_secs: i64,
        lease_ttl_secs: i64,
    ) -> Result<DirectAxlicWorkerClaim, PartnerError> {
        if worker_id.trim().is_empty() || lease_ttl_secs <= 0 {
            return Err(PartnerError::HandoverRejected(
                "worker_id must be non-empty and lease_ttl_secs must be positive".to_owned(),
            ));
        }

        let mut tx = self.cp_pool.begin().await.map_err(|e| {
            PartnerError::Backend(format!("begin claim_direct_axlic_issue_worker tx: {e}"))
        })?;

        let row = sqlx::query(
            "SELECT h.handover_id,
                    h.new_engagement_epoch,
                    h.pod_revoked,
                    h.kek_rewrapped,
                    h.status AS handover_status,
                    h.grace_basis_status,
                    h.direct_axlic_id,
                    h.direct_axlic_jcs,
                    FLOOR(EXTRACT(EPOCH FROM h.basis_started_at))::BIGINT AS basis_started_at_secs,
                    FLOOR(EXTRACT(EPOCH FROM h.grace_until_at))::BIGINT AS handover_grace_secs,
                    FLOOR(EXTRACT(EPOCH FROM g.handover_grace_until))::BIGINT AS grant_grace_secs,
                    o.status AS outbox_status,
                    o.result_jcs AS outbox_result_jcs,
                    o.claimed_by_worker_id,
                    FLOOR(EXTRACT(EPOCH FROM o.lease_expires_at))::BIGINT AS lease_expires_secs,
                    o.attempt_count
             FROM aifina_cp.cp_partner_handover h
             JOIN aifina_cp.cp_partner_client_grant g
               ON g.id = h.revoked_grant_id
             JOIN aifina_cp.cp_partner_handover_outbox o
               ON o.handover_id = h.handover_id
              AND o.new_engagement_epoch = h.new_engagement_epoch
              AND o.step_name = 'DIRECT_AXLIC_ISSUE'
             WHERE h.handover_id = $1
             FOR UPDATE OF h, o",
        )
        .bind(handover_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            PartnerError::Backend(format!("lock handover for direct issue claim failed: {e}"))
        })?;

        let Some(r) = row else {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{handover_id}` not found in Control Plane"
            )));
        };

        let new_epoch: i64 = r.get("new_engagement_epoch");
        let state = DirectAxlicPersistedState {
            handover_id: r.get("handover_id"),
            pod_revoked: r.get("pod_revoked"),
            kek_rewrapped: r.get("kek_rewrapped"),
            handover_status: r.get("handover_status"),
            grace_basis_status: r.get("grace_basis_status"),
            direct_axlic_id: r.get("direct_axlic_id"),
            direct_axlic_jcs: r.get("direct_axlic_jcs"),
            outbox_status: r.get("outbox_status"),
            outbox_result_jcs: r.get("outbox_result_jcs"),
        };
        let last_step = compute_last_confirmed_step(&state);

        if state.grace_basis_status != GRACE_BASIS_GRANTED {
            if state.grace_basis_status == GRACE_BASIS_HOLD_VERIFY_TERM {
                return Err(PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: handover `{}` is held for term verification ({}); last_confirmed_step={last_step}",
                    state.handover_id, state.grace_basis_status
                )));
            }
            return Err(PartnerError::HandoverRejected(format!(
                "subscription disabled before handover ({}): refusing to open GRACE_FULL write access without agreed basis; archive access (Z94) remains separate; handover_id={}; last_confirmed_step={last_step}",
                state.grace_basis_status, state.handover_id
            )));
        }

        let grace_until_secs = resolve_consistent_grace_secs(
            &state.handover_id,
            &state.grace_basis_status,
            r.get("handover_grace_secs"),
            r.get("grant_grace_secs"),
            last_step,
        )?
        .ok_or_else(|| {
            PartnerError::StaleEngagementConflict(format!(
                "Проверить срок: missing confirmed grace_until_at for handover `{}`; last_confirmed_step={last_step}",
                state.handover_id
            ))
        })?;

        match (&state.direct_axlic_id, &state.direct_axlic_jcs) {
            (Some(id), Some(jcs)) => {
                if state.handover_status == "COMPLETED"
                    && state.outbox_status == "COMPLETED"
                    && state.outbox_result_jcs == jcs.as_str()
                {
                    tx.commit().await.map_err(|e| {
                        PartnerError::Backend(format!("commit already_confirmed claim tx: {e}"))
                    })?;
                    return Ok(DirectAxlicWorkerClaim::AlreadyConfirmed {
                        direct_axlic_id: id.clone(),
                        direct_axlic_jcs: jcs.clone(),
                        grace_until_secs,
                    });
                }
                if state.outbox_status == "PENDING"
                    || (state.outbox_status == "COMPLETED"
                        && state.outbox_result_jcs == jcs.as_str())
                {
                    tx.commit().await.map_err(|e| {
                        PartnerError::Backend(format!("commit needs_reconcile claim tx: {e}"))
                    })?;
                    return Ok(DirectAxlicWorkerClaim::NeedsReconcile {
                        direct_axlic_id: id.clone(),
                        direct_axlic_jcs: jcs.clone(),
                        grace_until_secs,
                        last_confirmed_step: last_step.to_owned(),
                    });
                }
                return Err(PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: handover `{}` outbox result_jcs diverges from persisted direct_axlic `{id}`; last_confirmed_step={last_step}",
                    state.handover_id
                )));
            }
            (Some(_), None) | (None, Some(_)) => {
                return Err(PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: partial handover `{}` lacks complete direct_axlic evidence; last_confirmed_step={last_step}",
                    state.handover_id
                )));
            }
            (None, None) => {
                if state.handover_status != "INITIATED" || state.outbox_status != "PENDING" {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "Проверить срок: handover `{}` has status={} / outbox={} without persisted direct_axlic; last_confirmed_step={last_step}",
                        state.handover_id, state.handover_status, state.outbox_status
                    )));
                }
            }
        }

        let claimed_by: Option<String> = r.get("claimed_by_worker_id");
        let lease_expires_secs: Option<i64> = r.get("lease_expires_secs");
        if let (Some(holder), Some(exp)) = (claimed_by.as_deref(), lease_expires_secs)
            && holder != worker_id
            && exp > now_secs
        {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "DIRECT_AXLIC_ISSUE for handover `{}` already claimed by worker `{holder}` until {exp}; last_confirmed_step={last_step}",
                state.handover_id
            )));
        }

        let basis_started_at_secs = r
            .get::<Option<i64>, _>("basis_started_at_secs")
            .ok_or_else(|| {
                PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: missing confirmed basis_started_at for handover `{}`; last_confirmed_step={last_step}",
                    state.handover_id
                ))
            })?;

        let new_lease_exp = now_secs.saturating_add(lease_ttl_secs);
        let attempt_count: i32 = sqlx::query_scalar(
            "UPDATE aifina_cp.cp_partner_handover_outbox
             SET claimed_by_worker_id = $1,
                 lease_expires_at     = to_timestamp($2),
                 attempt_count        = attempt_count + 1
             WHERE handover_id = $3
               AND new_engagement_epoch = $4
               AND step_name = 'DIRECT_AXLIC_ISSUE'
             RETURNING attempt_count",
        )
        .bind(worker_id)
        .bind(new_lease_exp)
        .bind(handover_id)
        .bind(new_epoch)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| {
            PartnerError::Backend(format!("claim DIRECT_AXLIC_ISSUE lease failed: {e}"))
        })?;

        tx.commit().await.map_err(|e| {
            PartnerError::Backend(format!("commit claim_direct_axlic_issue_worker tx: {e}"))
        })?;

        Ok(DirectAxlicWorkerClaim::Claimed {
            worker_id: worker_id.to_owned(),
            basis_started_at_secs,
            grace_until_secs,
            attempt_count,
        })
    }

    /// Atomically persists the confirmed direct `.axlic` document, reference, and
    /// `DIRECT_AXLIC_ISSUE` outbox completion in a single PostgreSQL transaction under
    /// `FOR UPDATE` row locks.
    ///
    /// Never overwrites an already-confirmed or differing document; restores ONLY the
    /// missing outbox/status mark when an identical document was saved before a crash.
    pub async fn commit_direct_axlic_result(
        &self,
        handover_id: &str,
        worker_id: Option<&str>,
        direct_axlic_id: &str,
        signed_envelope_jcs: &str,
    ) -> Result<DirectAxlicCommitOutcome, PartnerError> {
        if direct_axlic_id.trim().is_empty() || signed_envelope_jcs.trim().is_empty() {
            return Err(PartnerError::HandoverRejected(
                "direct_axlic_id and signed_envelope_jcs must be non-empty".to_owned(),
            ));
        }
        if let Some(w) = worker_id
            && w.trim().is_empty()
        {
            return Err(PartnerError::HandoverRejected(
                "worker_id must be non-empty when provided".to_owned(),
            ));
        }

        let mut tx = self.cp_pool.begin().await.map_err(|e| {
            PartnerError::Backend(format!("begin commit_direct_axlic_result tx: {e}"))
        })?;

        let row = sqlx::query(
            "SELECT h.handover_id,
                    h.new_engagement_epoch,
                    h.pod_revoked,
                    h.kek_rewrapped,
                    h.status AS handover_status,
                    h.grace_basis_status,
                    h.direct_axlic_id,
                    h.direct_axlic_jcs,
                    o.status AS outbox_status,
                    o.result_jcs AS outbox_result_jcs,
                    o.claimed_by_worker_id
             FROM aifina_cp.cp_partner_handover h
             JOIN aifina_cp.cp_partner_handover_outbox o
               ON o.handover_id = h.handover_id
              AND o.new_engagement_epoch = h.new_engagement_epoch
              AND o.step_name = 'DIRECT_AXLIC_ISSUE'
             WHERE h.handover_id = $1
             FOR UPDATE OF h, o",
        )
        .bind(handover_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| PartnerError::Backend(format!("lock handover for direct commit: {e}")))?;

        let Some(r) = row else {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{handover_id}` or DIRECT_AXLIC_ISSUE outbox task not found"
            )));
        };

        let new_epoch: i64 = r.get("new_engagement_epoch");
        let claimed_by: Option<String> = r.get("claimed_by_worker_id");
        let state = DirectAxlicPersistedState {
            handover_id: r.get("handover_id"),
            pod_revoked: r.get("pod_revoked"),
            kek_rewrapped: r.get("kek_rewrapped"),
            handover_status: r.get("handover_status"),
            grace_basis_status: r.get("grace_basis_status"),
            direct_axlic_id: r.get("direct_axlic_id"),
            direct_axlic_jcs: r.get("direct_axlic_jcs"),
            outbox_status: r.get("outbox_status"),
            outbox_result_jcs: r.get("outbox_result_jcs"),
        };

        let last_step = compute_last_confirmed_step(&state);
        let action = classify_direct_axlic_commit(&state, direct_axlic_id, signed_envelope_jcs)?;

        if action == DirectAxlicCommitAction::CommitFresh {
            check_worker_lease_for_fresh_commit(
                handover_id,
                worker_id,
                claimed_by.as_deref(),
                last_step,
            )?;
        }

        let outcome = match action {
            DirectAxlicCommitAction::NoOpAlreadyConfirmed => {
                DirectAxlicCommitOutcome::AlreadyConfirmed
            }
            DirectAxlicCommitAction::CommitFresh => {
                let h_res = sqlx::query(
                    "UPDATE aifina_cp.cp_partner_handover
                     SET direct_axlic_id  = $2,
                         direct_axlic_jcs = $3,
                         status           = 'COMPLETED',
                         completed_at     = COALESCE(completed_at, now())
                     WHERE handover_id = $1
                       AND direct_axlic_id IS NULL
                       AND direct_axlic_jcs IS NULL",
                )
                .bind(handover_id)
                .bind(direct_axlic_id)
                .bind(signed_envelope_jcs)
                .execute(&mut *tx)
                .await
                .map_err(|e| PartnerError::Backend(format!("complete_handover update: {e}")))?;
                if h_res.rows_affected() != 1 {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "handover `{handover_id}` modified concurrently during direct_axlic commit"
                    )));
                }

                let o_res = sqlx::query(
                    "UPDATE aifina_cp.cp_partner_handover_outbox
                     SET status               = 'COMPLETED',
                         result_jcs           = $3,
                         completed_at         = COALESCE(completed_at, now()),
                         claimed_by_worker_id = NULL,
                         lease_expires_at     = NULL
                     WHERE handover_id = $1
                       AND new_engagement_epoch = $2
                       AND step_name = 'DIRECT_AXLIC_ISSUE'
                       AND status = 'PENDING'",
                )
                .bind(handover_id)
                .bind(new_epoch)
                .bind(signed_envelope_jcs)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    PartnerError::Backend(format!(
                        "update handover outbox DIRECT_AXLIC_ISSUE failed: {e}"
                    ))
                })?;
                if o_res.rows_affected() != 1 {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "handover `{handover_id}` DIRECT_AXLIC_ISSUE outbox modified concurrently"
                    )));
                }
                DirectAxlicCommitOutcome::Committed
            }
            DirectAxlicCommitAction::RecoverMissingOutboxMark => {
                let h_res = sqlx::query(
                    "UPDATE aifina_cp.cp_partner_handover
                     SET status       = 'COMPLETED',
                         completed_at = COALESCE(completed_at, now())
                     WHERE handover_id = $1
                       AND direct_axlic_id = $2
                       AND direct_axlic_jcs = $3",
                )
                .bind(handover_id)
                .bind(direct_axlic_id)
                .bind(signed_envelope_jcs)
                .execute(&mut *tx)
                .await
                .map_err(|e| PartnerError::Backend(format!("reconcile handover status: {e}")))?;
                if h_res.rows_affected() != 1 {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "handover `{handover_id}` document changed during outbox recovery"
                    )));
                }

                let o_res = sqlx::query(
                    "UPDATE aifina_cp.cp_partner_handover_outbox
                     SET status               = 'COMPLETED',
                         result_jcs           = $3,
                         completed_at         = COALESCE(completed_at, now()),
                         claimed_by_worker_id = NULL,
                         lease_expires_at     = NULL
                     WHERE handover_id = $1
                       AND new_engagement_epoch = $2
                       AND step_name = 'DIRECT_AXLIC_ISSUE'",
                )
                .bind(handover_id)
                .bind(new_epoch)
                .bind(signed_envelope_jcs)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    PartnerError::Backend(format!("reconcile DIRECT_AXLIC_ISSUE outbox: {e}"))
                })?;
                if o_res.rows_affected() != 1 {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "handover `{handover_id}` missing DIRECT_AXLIC_ISSUE outbox during recovery"
                    )));
                }
                DirectAxlicCommitOutcome::RecoveredMissingOutboxMark
            }
        };

        tx.commit().await.map_err(|e| {
            PartnerError::Backend(format!("commit commit_direct_axlic_result tx: {e}"))
        })?;
        Ok(outcome)
    }

    /// Recovery path ("Проверка возврата"): verifies the persisted `.axlic` envelope
    /// cryptographically against `trusted_keys`, the handover's `tenant_account_id`, and the
    /// persisted Control Plane grace boundary (`grace_until_at`), then restores ONLY the missing
    /// `DIRECT_AXLIC_ISSUE` completion mark without issuing a second license, writing a fresh
    /// document, or overwriting the persisted document.
    pub async fn reconcile_direct_axlic_step(
        &self,
        handover_id: &str,
        expected_direct_axlic_id: &str,
        verified_envelope_jcs: &str,
        trusted_keys: &TrustedKeyRing,
    ) -> Result<DirectAxlicCommitOutcome, PartnerError> {
        if expected_direct_axlic_id.trim().is_empty() || verified_envelope_jcs.trim().is_empty() {
            return Err(PartnerError::HandoverRejected(
                "expected_direct_axlic_id and verified_envelope_jcs must be non-empty".to_owned(),
            ));
        }

        let verified = parse_and_verify_axlic(verified_envelope_jcs, trusted_keys, None).map_err(
            |p| {
                PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: direct_axlic cryptographic verification failed for handover `{handover_id}`: {} ({})",
                    p.code, p.detail
                ))
            },
        )?;

        if verified.envelope.payload.envelope_id != expected_direct_axlic_id {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "Проверить срок: direct_axlic envelope_id `{}` != expected `{expected_direct_axlic_id}` for handover `{handover_id}`",
                verified.envelope.payload.envelope_id
            )));
        }

        let doc_expires_iso = verified
            .envelope
            .payload
            .plane_a_instance
            .expires_at
            .as_deref()
            .ok_or_else(|| {
                PartnerError::StaleEngagementConflict(format!(
                    "Проверить срок: direct_axlic `{expected_direct_axlic_id}` missing expires_at for handover `{handover_id}`"
                ))
            })?;
        let doc_expires_secs = parse_iso_utc_epoch_secs(doc_expires_iso).map_err(|_| {
            PartnerError::StaleEngagementConflict(format!(
                "Проверить срок: direct_axlic `{expected_direct_axlic_id}` has unparseable expires_at `{doc_expires_iso}` for handover `{handover_id}`"
            ))
        })?;

        let mut tx = self.cp_pool.begin().await.map_err(|e| {
            PartnerError::Backend(format!("begin reconcile_direct_axlic_step tx: {e}"))
        })?;

        let row = sqlx::query(
            "SELECT h.handover_id,
                    h.tenant_account_id,
                    h.new_engagement_epoch,
                    h.pod_revoked,
                    h.kek_rewrapped,
                    h.status AS handover_status,
                    h.grace_basis_status,
                    h.direct_axlic_id,
                    h.direct_axlic_jcs,
                    FLOOR(EXTRACT(EPOCH FROM h.grace_until_at))::BIGINT AS handover_grace_secs,
                    FLOOR(EXTRACT(EPOCH FROM g.handover_grace_until))::BIGINT AS grant_grace_secs,
                    o.status AS outbox_status,
                    o.result_jcs AS outbox_result_jcs
             FROM aifina_cp.cp_partner_handover h
             JOIN aifina_cp.cp_partner_client_grant g
               ON g.id = h.revoked_grant_id
             JOIN aifina_cp.cp_partner_handover_outbox o
               ON o.handover_id = h.handover_id
              AND o.new_engagement_epoch = h.new_engagement_epoch
              AND o.step_name = 'DIRECT_AXLIC_ISSUE'
             WHERE h.handover_id = $1
             FOR UPDATE OF h, o",
        )
        .bind(handover_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| {
            PartnerError::Backend(format!("lock handover for direct reconcile failed: {e}"))
        })?;

        let Some(r) = row else {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{handover_id}` or DIRECT_AXLIC_ISSUE outbox task not found"
            )));
        };

        let tenant_account_id: String = r.get("tenant_account_id");
        let new_epoch: i64 = r.get("new_engagement_epoch");
        let state = DirectAxlicPersistedState {
            handover_id: r.get("handover_id"),
            pod_revoked: r.get("pod_revoked"),
            kek_rewrapped: r.get("kek_rewrapped"),
            handover_status: r.get("handover_status"),
            grace_basis_status: r.get("grace_basis_status"),
            direct_axlic_id: r.get("direct_axlic_id"),
            direct_axlic_jcs: r.get("direct_axlic_jcs"),
            outbox_status: r.get("outbox_status"),
            outbox_result_jcs: r.get("outbox_result_jcs"),
        };
        let last_step = compute_last_confirmed_step(&state);
        let basis_grace = resolve_consistent_grace_secs(
            &state.handover_id,
            &state.grace_basis_status,
            r.get("handover_grace_secs"),
            r.get("grant_grace_secs"),
            last_step,
        )?
        .ok_or_else(|| {
            PartnerError::StaleEngagementConflict(format!(
                "Проверить срок: handover `{handover_id}` has no confirmed grace boundary; last_confirmed_step={last_step}"
            ))
        })?;

        if doc_expires_secs != basis_grace {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "Проверить срок: direct_axlic expires_at ({doc_expires_secs}) != persisted grace_until ({basis_grace}) for handover `{handover_id}`; last_confirmed_step={last_step}"
            )));
        }

        let action = validate_reconcile_direct_axlic(
            &state,
            &tenant_account_id,
            &verified.envelope.payload.account_id,
            expected_direct_axlic_id,
            verified_envelope_jcs,
        )?;

        let outcome = match action {
            DirectAxlicCommitAction::NoOpAlreadyConfirmed => {
                DirectAxlicCommitOutcome::AlreadyConfirmed
            }
            DirectAxlicCommitAction::RecoverMissingOutboxMark => {
                let h_res = sqlx::query(
                    "UPDATE aifina_cp.cp_partner_handover
                     SET status       = 'COMPLETED',
                         completed_at = COALESCE(completed_at, now())
                     WHERE handover_id = $1
                       AND direct_axlic_id = $2
                       AND direct_axlic_jcs = $3",
                )
                .bind(handover_id)
                .bind(expected_direct_axlic_id)
                .bind(verified_envelope_jcs)
                .execute(&mut *tx)
                .await
                .map_err(|e| PartnerError::Backend(format!("reconcile handover status: {e}")))?;
                if h_res.rows_affected() != 1 {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "handover `{handover_id}` document changed during outbox recovery"
                    )));
                }

                let o_res = sqlx::query(
                    "UPDATE aifina_cp.cp_partner_handover_outbox
                     SET status               = 'COMPLETED',
                         result_jcs           = $3,
                         completed_at         = COALESCE(completed_at, now()),
                         claimed_by_worker_id = NULL,
                         lease_expires_at     = NULL
                     WHERE handover_id = $1
                       AND new_engagement_epoch = $2
                       AND step_name = 'DIRECT_AXLIC_ISSUE'",
                )
                .bind(handover_id)
                .bind(new_epoch)
                .bind(verified_envelope_jcs)
                .execute(&mut *tx)
                .await
                .map_err(|e| {
                    PartnerError::Backend(format!("reconcile DIRECT_AXLIC_ISSUE outbox: {e}"))
                })?;
                if o_res.rows_affected() != 1 {
                    return Err(PartnerError::StaleEngagementConflict(format!(
                        "handover `{handover_id}` missing DIRECT_AXLIC_ISSUE outbox during recovery"
                    )));
                }
                DirectAxlicCommitOutcome::RecoveredMissingOutboxMark
            }
            DirectAxlicCommitAction::CommitFresh => {
                unreachable!("validate_reconcile_direct_axlic forbids CommitFresh")
            }
        };

        tx.commit().await.map_err(|e| {
            PartnerError::Backend(format!("commit reconcile_direct_axlic_step tx: {e}"))
        })?;
        Ok(outcome)
    }
}
