//! Control Plane `(generation, counter)` auth epochs, `org_placement` CAS, `auth_jti_seen`,
//! 21-table GRANT/ownership matrix, and lossless `xid8` `CursorReconciler`.

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

use crate::tenant_tx::map_sqlx_error;

/// PostgreSQL `NOTIFY` channel carrying committed `(generation, counter)` auth epoch bumps.
pub const AUTH_EPOCH_NOTIFY_CHANNEL: &str = "aifina_auth_epoch_invalidation";

/// Ownership/GRANT matrix for all 21 live `aifina_cp` tables (`(table, portal_backed, applier_select, rt_update)`).
pub const CP_TABLE_OWNERSHIP_MATRIX: [(&str, bool, bool, bool); 21] = [
    ("cp_tenant_account", true, true, false),
    ("cp_pod_catalog", false, false, false),
    ("cp_tenant_placement", false, true, false),
    ("cp_mode_migration_job", false, false, false),
    ("cp_partner_firm", false, false, false),
    ("cp_partner_staff", false, false, false),
    ("cp_partner_pool_assignment", false, false, false),
    ("cp_partner_client_grant", false, false, false),
    ("cp_partner_client_radar", false, false, true),
    ("cp_runtime_authority_ledger", false, false, false),
    ("cp_account_entitlement", false, true, false),
    ("cp_entitlement_instance_seq", false, true, false),
    ("cp_entitlement_outbox", false, true, false),
    ("cp_account_ai_credit_budget", false, false, false),
    ("cp_account_ai_credit_reservation", false, false, false),
    ("cp_partner_staff_revocation_log", false, false, false),
    ("cp_org_eio_verification", false, false, false),
    ("cp_partner_handover", false, false, true),
    ("cp_partner_handover_outbox", false, false, true),
    ("cp_handover_tariffler_snapshot", true, false, true),
    ("cp_partner_delegation", false, false, true),
];

/// Distributed monotonic epoch pair `(generation, counter)` (`generation` bumps on PITR restore).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct EpochPair {
    /// Restore generation (`>= 1`).
    pub generation: u64,
    /// Monotonic counter (`>= 1`).
    pub counter: u64,
}
impl Default for EpochPair {
    fn default() -> Self {
        Self::new(1, 1)
    }
}
impl EpochPair {
    /// Constructs an [`EpochPair`] clamping zero components to `1`.
    #[must_use]
    pub const fn new(g: u64, c: u64) -> Self {
        let (generation, counter) = (if g == 0 { 1 } else { g }, if c == 0 { 1 } else { c });
        Self {
            generation,
            counter,
        }
    }
    fn from_row((g, c): (i64, i64)) -> Self {
        Self::new(u64::try_from(g).unwrap_or(1), u64::try_from(c).unwrap_or(1))
    }
}

/// Reconciled `cp_entitlement_outbox` record observed strictly below `pg_snapshot_xmin`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxReconciledRow {
    /// Outbox ID.
    pub outbox_id: i64,
    /// Transaction `xid8`.
    pub commit_xid: u64,
    /// Envelope seq.
    pub envelope_seq: i64,
}

/// Lossless `xid8` watermark cursor backed by `pg_snapshot_xmin(pg_current_snapshot())`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CursorReconciler {
    /// Exclusive lower bound `xid8`.
    pub last_xmin: u64,
    /// Last `outbox_id` at `last_xmin`.
    pub last_outbox_id: i64,
}

fn pg_err(id: &str) -> impl FnOnce(sqlx::Error) -> ProblemDetails + '_ {
    move |e| map_sqlx_error(e, id).to_problem_details()
}

const SQL_XMIN: &str = "SELECT pg_snapshot_xmin(pg_current_snapshot())::text";
const SQL_BATCH: &str = "SELECT outbox_id,commit_xid::text,envelope_seq FROM aifina_cp.cp_entitlement_outbox WHERE target_pod_id=$1 AND commit_xid<($2::text)::xid8 AND (commit_xid>($3::text)::xid8 OR (commit_xid=($3::text)::xid8 AND outbox_id>$4)) ORDER BY commit_xid ASC,outbox_id ASC LIMIT $5";
const SQL_BUMP: &str =
    "SELECT out_generation,out_counter FROM aifina_cp.cp_bump_auth_epoch($1,$2,$3)";
const SQL_GET_EP: &str = "SELECT generation,counter FROM aifina_cp.auth_policy_epochs WHERE scope_kind=$1 AND scope_id=$2";
const SQL_JTI: &str = "SELECT aifina_cp.cp_consume_stepup_jti($1,$2,$3,$4,$5)";
const SQL_CAS_PL: &str = "SELECT aifina_cp.cp_cas_org_placement($1,$2,NULL,$3,$3,$4,$5)";
const SQL_GET_PL: &str =
    "SELECT placement_epoch,freeze_state FROM aifina_cp.org_placement WHERE org_id=$1";

impl CursorReconciler {
    /// Polls committed `cp_entitlement_outbox` rows strictly below `pg_snapshot_xmin`.
    pub async fn poll_committed_batch(
        &mut self,
        cp: &PgPool,
        pod: &str,
        limit: i64,
    ) -> Result<Vec<OutboxReconciledRow>, ProblemDetails> {
        let cap = limit.clamp(1, 1000);
        let xs: String = sqlx::query_scalar(SQL_XMIN)
            .fetch_one(cp)
            .await
            .map_err(pg_err(pod))?;
        let safe: u64 = xs.parse().map_err(|e| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", format!("{e}"))
                .with_status(503)
        })?;
        let q = sqlx::query_as::<_, (i64, String, i64)>(SQL_BATCH)
            .bind(pod)
            .bind(safe.to_string())
            .bind(self.last_xmin.to_string())
            .bind(self.last_outbox_id)
            .bind(cap);
        let mut out = Vec::new();
        for (outbox_id, x, envelope_seq) in q.fetch_all(cp).await.map_err(pg_err(pod))? {
            out.push(OutboxReconciledRow {
                outbox_id,
                commit_xid: x.parse().unwrap_or(0),
                envelope_seq,
            });
        }
        if i64::try_from(out.len()).unwrap_or(0) < cap {
            if safe > self.last_xmin {
                (self.last_xmin, self.last_outbox_id) = (safe, 0);
            }
        } else if let Some(last) = out.last() {
            (self.last_xmin, self.last_outbox_id) = (last.commit_xid, last.outbox_id);
        }
        Ok(out)
    }
}

/// Atomically bumps `(generation, counter)` in `aifina_cp.auth_policy_epochs` and emits `NOTIFY`.
pub async fn cp_bump_auth_epoch(
    p: &PgPool,
    k: &str,
    id: &str,
    bump: bool,
) -> Result<EpochPair, ProblemDetails> {
    let r = sqlx::query_as(SQL_BUMP)
        .bind(k)
        .bind(id)
        .bind(bump)
        .fetch_one(p)
        .await
        .map_err(pg_err(id))?;
    Ok(EpochPair::from_row(r))
}

/// Reads the live `(generation, counter)` from `aifina_cp.auth_policy_epochs`.
pub async fn cp_get_auth_epoch(p: &PgPool, k: &str, id: &str) -> Result<EpochPair, ProblemDetails> {
    let r = sqlx::query_as(SQL_GET_EP)
        .bind(k)
        .bind(id)
        .fetch_optional(p)
        .await
        .map_err(pg_err(id))?;
    Ok(r.map_or_else(EpochPair::default, EpochPair::from_row))
}

/// Atomically claims a single-use Step-Up proof `jti` in `aifina_cp.auth_jti_seen`.
pub async fn cp_consume_stepup_jti(
    p: &PgPool,
    k: (&str, &str, &str),
    t: (i64, i64),
) -> Result<bool, ProblemDetails> {
    let q = sqlx::query_scalar(SQL_JTI)
        .bind(k.0)
        .bind(k.1)
        .bind(k.2)
        .bind(t.0)
        .bind(t.1);
    q.fetch_one(p).await.map_err(pg_err(k.0))
}

/// Inserts (`exp = 0`) or CAS-advances (`exp >= 1`) `aifina_cp.org_placement`.
pub async fn cp_cas_org_placement(
    p: &PgPool,
    ids: (&str, &str, &str),
    exp: i64,
    freeze: &str,
) -> Result<i64, ProblemDetails> {
    let q = sqlx::query_scalar(SQL_CAS_PL)
        .bind(ids.0)
        .bind(ids.1)
        .bind(ids.2)
        .bind(exp)
        .bind(freeze);
    q.fetch_one(p).await.map_err(pg_err(ids.0))
}

/// Fetches `(placement_epoch, freeze_state)` from `aifina_cp.org_placement` for `org`.
pub async fn cp_get_org_placement(
    p: &PgPool,
    org: &str,
) -> Result<Option<(i64, String)>, ProblemDetails> {
    sqlx::query_as(SQL_GET_PL)
        .bind(org)
        .fetch_optional(p)
        .await
        .map_err(pg_err(org))
}

#[cfg(test)]
mod tests {
    use super::{CP_TABLE_OWNERSHIP_MATRIX, EpochPair};
    use std::collections::BTreeSet;
    #[test]
    fn epoch_pair_and_21_table_matrix_invariants() {
        assert!(EpochPair::new(2, 1) > EpochPair::new(1, u64::MAX));
        assert!(EpochPair::new(1, 3) > EpochPair::new(1, 2));
        assert_eq!(EpochPair::new(0, 0), EpochPair::default());
        let names: BTreeSet<&str> = CP_TABLE_OWNERSHIP_MATRIX.iter().map(|e| e.0).collect();
        assert_eq!((CP_TABLE_OWNERSHIP_MATRIX.len(), names.len()), (21, 21));
        assert_eq!(CP_TABLE_OWNERSHIP_MATRIX.iter().filter(|e| e.2).count(), 5);
    }
}
