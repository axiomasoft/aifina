//! Control Plane `(generation, counter)` auth epochs, `org_placement` CAS, `auth_jti_seen`,
//! 21-table GRANT/ownership matrix, and lossless `xid8` `CursorReconciler`.
use crate::tenant_tx::map_sqlx_error;
use aifina_core::ProblemDetails as P;
use serde::{Deserialize, Serialize};
use sqlx::PgPool;

/// PostgreSQL `NOTIFY` channel carrying committed `(generation, counter)` auth epoch bumps.
pub const AUTH_EPOCH_NOTIFY_CHANNEL: &str = "aifina_auth_epoch_invalidation";
/// 21-table `aifina_cp` ownership/GRANT matrix (`table:applier_sel:rt_upd`).
pub const CP_TABLE_OWNERSHIP_MATRIX: &str = "cp_tenant_account:10,cp_pod_catalog:00,cp_tenant_placement:10,cp_mode_migration_job:00,cp_partner_firm:00,cp_partner_staff:00,cp_partner_pool_assignment:00,cp_partner_client_grant:00,cp_partner_client_radar:01,cp_runtime_authority_ledger:00,cp_account_entitlement:10,cp_entitlement_instance_seq:10,cp_entitlement_outbox:10,cp_account_ai_credit_budget:00,cp_account_ai_credit_reservation:00,cp_partner_staff_revocation_log:00,cp_org_eio_verification:00,cp_partner_handover:01,cp_partner_handover_outbox:01,cp_handover_tariffler_snapshot:01,cp_partner_delegation:01";
/// Distributed monotonic epoch pair `(generation, counter)` (`generation` bumps on PITR).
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
        Self {
            generation: if g == 0 { 1 } else { g },
            counter: if c == 0 { 1 } else { c },
        }
    }
    fn row((g, c): (i64, i64)) -> Self {
        Self::new(g.try_into().unwrap_or(1), c.try_into().unwrap_or(1))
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
type R<T> = Result<T, P>;
fn pe(id: &str) -> impl FnOnce(sqlx::Error) -> P + '_ {
    move |e| map_sqlx_error(e, id).to_problem_details()
}
impl CursorReconciler {
    /// Polls committed `cp_entitlement_outbox` rows strictly below `pg_snapshot_xmin`.
    pub async fn poll_committed_batch(
        &mut self,
        cp: &PgPool,
        pod: &str,
        lim: i64,
    ) -> R<Vec<OutboxReconciledRow>> {
        let cap = lim.clamp(1, 1000);
        const X: &str = "SELECT pg_snapshot_xmin(pg_current_snapshot())::text";
        let xs: String = sqlx::query_scalar(X).fetch_one(cp).await.map_err(pe(pod))?;
        let e503 =
            |e| P::from_code("aifina.infra.upstream_unavailable", format!("{e}")).with_status(503);
        let safe: u64 = xs.parse().map_err(e503)?;
        const Q: &str = "SELECT o.outbox_id,o.commit_xid::text AS commit_xid_text,o.envelope_seq FROM aifina_cp.cp_entitlement_outbox o WHERE o.target_pod_id=$1 AND o.commit_xid<($2::text)::xid8 AND (o.commit_xid>($3::text)::xid8 OR (o.commit_xid=($3::text)::xid8 AND o.outbox_id>$4)) ORDER BY o.commit_xid ASC,o.outbox_id ASC LIMIT $5";
        let q = sqlx::query_as::<_, (i64, String, i64)>(Q).bind(pod);
        let q = q.bind(safe.to_string()).bind(self.last_xmin.to_string());
        let rows = q.bind(self.last_outbox_id).bind(cap).fetch_all(cp).await;
        let mut out = Vec::new();
        for (outbox_id, x, envelope_seq) in rows.map_err(pe(pod))? {
            let commit_xid = x.parse().unwrap_or(0);
            out.push(OutboxReconciledRow {
                outbox_id,
                commit_xid,
                envelope_seq,
            });
        }
        if i64::try_from(out.len()).unwrap_or(0) < cap {
            if safe > self.last_xmin {
                (self.last_xmin, self.last_outbox_id) = (safe, 0);
            }
        } else if let Some(l) = out.last() {
            (self.last_xmin, self.last_outbox_id) = (l.commit_xid, l.outbox_id);
        }
        Ok(out)
    }
}
/// Atomically bumps `(generation, counter)` in `aifina_cp.auth_policy_epochs` and emits `NOTIFY`.
pub async fn cp_bump_auth_epoch(p: &PgPool, k: &str, id: &str, b: bool) -> R<EpochPair> {
    let q = sqlx::query_as(
        "SELECT out_generation,out_counter FROM aifina_cp.cp_bump_auth_epoch($1,$2,$3)",
    );
    let r = q.bind(k).bind(id).bind(b).fetch_one(p).await;
    Ok(EpochPair::row(r.map_err(pe(id))?))
}
/// Reads live `(generation, counter)` from `aifina_cp.auth_policy_epochs`.
pub async fn cp_get_auth_epoch(p: &PgPool, k: &str, id: &str) -> R<EpochPair> {
    let q = sqlx::query_as(
        "SELECT generation,counter FROM aifina_cp.auth_policy_epochs WHERE scope_kind=$1 AND scope_id=$2",
    );
    let r = q.bind(k).bind(id).fetch_optional(p).await;
    Ok(r.map_err(pe(id))?
        .map_or_else(EpochPair::default, EpochPair::row))
}
/// Atomically claims single-use Step-Up `jti` in `aifina_cp.auth_jti_seen`.
pub async fn cp_consume_stepup_jti(p: &PgPool, k: (&str, &str, &str), t: (i64, i64)) -> R<bool> {
    let q = sqlx::query_scalar("SELECT aifina_cp.cp_consume_stepup_jti($1,$2,$3,$4,$5)");
    let q = q.bind(k.0).bind(k.1).bind(k.2);
    q.bind(t.0).bind(t.1).fetch_one(p).await.map_err(pe(k.0))
}
/// Inserts (`exp = 0`) or CAS-advances (`exp >= 1`) `aifina_cp.org_placement`.
pub async fn cp_cas_org_placement(p: &PgPool, i: (&str, &str, &str), e: i64, f: &str) -> R<i64> {
    let q = sqlx::query_scalar("SELECT aifina_cp.cp_cas_org_placement($1,$2,NULL,$3,$3,$4,$5)");
    let q = q.bind(i.0).bind(i.1).bind(i.2);
    q.bind(e).bind(f).fetch_one(p).await.map_err(pe(i.0))
}
/// Fetches `(placement_epoch, freeze_state)` from `org_placement` (reconciled with `cp_tenant_placement`).
pub async fn cp_get_org_placement(p: &PgPool, org: &str) -> R<Option<(i64, String)>> {
    let q = sqlx::query_as(
        "SELECT placement_epoch,freeze_state FROM aifina_cp.org_placement WHERE org_id=$1 UNION ALL SELECT placement_epoch,freeze_state FROM aifina_cp.cp_tenant_placement WHERE org_id=$1 AND NOT EXISTS (SELECT 1 FROM aifina_cp.org_placement WHERE org_id=$1) LIMIT 1",
    );
    q.bind(org).fetch_optional(p).await.map_err(pe(org))
}
