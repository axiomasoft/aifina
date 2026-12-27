//! PostgreSQL Control Plane & Data Plane TX2 repository for `PartnerHandoverRepository`
//! and production `PgHandoverTarifflerSnapshotProvider`.

use std::sync::Arc;

use aifina_licensing::TarifflerSignedSnapshotV1;
use aifina_partners::PartnerError;
use aifina_partners::client_handover::{
    DurableHandoverRecord, HandoverRequest, HandoverTarifflerSnapshotProvider,
    PartnerHandoverRepository,
};
use aifina_ports::BoxFuture;
use sqlx::{PgPool, Row};

use crate::placement_router::PlacementRouter;
use crate::tenant_tx::{TenantPrologueCtx, begin_write_tx};

#[cfg(test)]
#[path = "handover_tests.rs"]
mod tests;

/// Expected engagement binding and intent verified atomically under CP row lock.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HandoverIntentBinding {
    /// Expected active partner firm identifier (`cp_partner_client_grant.partner_firm_id`).
    pub expected_partner_firm_id: Option<String>,
    /// Expected active partner grant identifier (`cp_partner_client_grant.id`).
    pub expected_grant_id: Option<String>,
    /// Expected active engagement epoch (`cp_partner_client_grant.engagement_epoch`).
    pub expected_engagement_epoch: Option<i64>,
    /// Explicit handover intent (`"TERMINATE_PARTNER_HANDOVER"`).
    pub intent: Option<String>,
}

/// Outcome of an atomic Control Plane handover initiation, distinguishing a fresh
/// transition from an idempotent replay of an already-committed handover record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoverInitiationOutcome {
    /// Durable Control Plane handover record.
    pub record: DurableHandoverRecord,
    /// `true` when CP returned the existing record for `(org_id, idempotency_key)`.
    pub is_idempotent_replay: bool,
}

/// Persisted Control Plane handover outbox step for recovery inspection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoverOutboxStep {
    /// Step name (`POD_REVOKE`, `KEK_REWRAP`, `DIRECT_AXLIC_ISSUE`).
    pub step_name: String,
    /// Step status (`PENDING` or `COMPLETED`).
    pub status: String,
    /// New engagement epoch bound to this outbox task.
    pub new_engagement_epoch: i64,
}

/// Counts recorded when committing a pod `POD_REVOKE` cutover transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PodRevokeOutcome {
    /// Resolved pod tenant identifier (`ten_...`).
    pub tenant_id: String,
    /// Number of stale `agt_autonomy_grants` transitioned from `ACTIVE` to `REVOKED`.
    pub revoked_grants: u64,
    /// Number of stale `partner_confirmation_tokens` transitioned from `PREPARED` to `INVALIDATED`.
    pub invalidated_tokens: u64,
    /// `true` when the `POD_REVOKE` step log row was inserted on this attempt (`false` on replay).
    pub step_logged: bool,
}

/// Resolves a pod `tenant_id` (`ten_...`) from an authoritative Control Plane `tenant_account_id`
/// without falling back to hardcoded identifiers.
pub(crate) fn resolve_pod_tenant_id(
    cp_tenant_account_id: Option<&str>,
    expected_tenant_account_id: &str,
    org_id: &str,
) -> Result<String, PartnerError> {
    let raw_tid = cp_tenant_account_id.ok_or_else(|| {
        PartnerError::StaleEngagementConflict(format!(
            "no Control Plane placement tenant_account_id found for org `{org_id}`"
        ))
    })?;
    if raw_tid != expected_tenant_account_id {
        return Err(PartnerError::StaleEngagementConflict(format!(
            "handover tenant_account_id `{expected_tenant_account_id}` does not match CP placement `{raw_tid}` for org `{org_id}`"
        )));
    }
    if raw_tid.starts_with("ten_") {
        Ok(raw_tid.to_owned())
    } else if let Some(rest) = raw_tid.strip_prefix("acc_") {
        Ok(format!("ten_{rest}"))
    } else {
        Err(PartnerError::Backend(format!(
            "unsupported tenant_account_id prefix for org `{org_id}`: `{raw_tid}`"
        )))
    }
}

/// Checks whether a committed Control Plane handover row matches the requested target binding.
pub(crate) fn handover_target_matches(
    actual: &DurableHandoverRecord,
    expected: &DurableHandoverRecord,
) -> Result<(), PartnerError> {
    if expected.new_engagement_epoch <= expected.old_engagement_epoch {
        return Err(PartnerError::StaleEngagementConflict(format!(
            "handover `{}` invalid epoch transition {} -> {}",
            expected.handover_id, expected.old_engagement_epoch, expected.new_engagement_epoch
        )));
    }
    let mismatches = [
        ("org_id", actual.org_id != expected.org_id),
        (
            "tenant_account_id",
            actual.tenant_account_id != expected.tenant_account_id,
        ),
        (
            "partner_firm_id",
            actual.partner_firm_id != expected.partner_firm_id,
        ),
        (
            "revoked_grant_id",
            actual.revoked_grant_id != expected.revoked_grant_id,
        ),
        (
            "old_engagement_epoch",
            actual.old_engagement_epoch != expected.old_engagement_epoch,
        ),
        (
            "new_engagement_epoch",
            actual.new_engagement_epoch != expected.new_engagement_epoch,
        ),
    ];
    for (field, differed) in mismatches {
        if differed {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{}` target mismatch on `{field}`",
                expected.handover_id
            )));
        }
    }
    Ok(())
}

tokio::task_local! {
    static HANDOVER_INTENT_BINDING: HandoverIntentBinding;
}

/// Scopes a [`HandoverIntentBinding`] for the duration of `fut` so `PartnerHandoverRepository::initiate_cp_handover`
/// enforces expected firm/grant/epoch/intent atomically inside `cp_initiate_client_handover`.
pub async fn with_handover_binding<F, T>(binding: HandoverIntentBinding, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    HANDOVER_INTENT_BINDING.scope(binding, fut).await
}

/// Maps PostgreSQL SQLSTATE errors from `cp_initiate_client_handover` to domain [`PartnerError`].
#[must_use]
pub(crate) fn map_cp_handover_sqlstate(code: Option<&str>, message: &str) -> PartnerError {
    match code {
        Some("42501" | "22023") => PartnerError::HandoverRejected(message.to_owned()),
        Some("23505" | "40001" | "P0002") => {
            PartnerError::StaleEngagementConflict(message.to_owned())
        }
        _ => PartnerError::Backend(format!("cp_initiate_client_handover failed: {message}")),
    }
}

/// Server-observed active partner engagement row from `aifina_cp.cp_partner_client_grant`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivePartnerEngagement {
    /// Active partner firm identifier (`cp_partner_client_grant.partner_firm_id`).
    pub partner_firm_id: String,
    /// Active partner grant identifier (`cp_partner_client_grant.id`).
    pub grant_id: String,
    /// Current engagement epoch (`cp_partner_client_grant.engagement_epoch`).
    pub engagement_epoch: i64,
}

/// Real PostgreSQL Control Plane + Data Plane implementation of [`PartnerHandoverRepository`].
#[derive(Clone)]
pub struct PgPartnerHandoverRepository {
    cp_pool: PgPool,
    placement_router: Arc<PlacementRouter>,
}

impl PgPartnerHandoverRepository {
    /// Creates a new [`PgPartnerHandoverRepository`].
    #[must_use]
    pub fn new(cp_pool: PgPool, placement_router: Arc<PlacementRouter>) -> Self {
        Self {
            cp_pool,
            placement_router,
        }
    }

    /// Reads the active partner engagement (`partner_firm_id`, `grant_id`, `engagement_epoch`)
    /// for `org_id` from Control Plane (`aifina_cp.cp_partner_client_grant`).
    pub async fn active_engagement_binding(
        &self,
        org_id: &str,
    ) -> Result<Option<ActivePartnerEngagement>, PartnerError> {
        let row = sqlx::query(
            "SELECT partner_firm_id, id AS grant_id, engagement_epoch
             FROM aifina_cp.cp_partner_client_grant
             WHERE org_id = $1 AND status = 'ACTIVE'
             ORDER BY engagement_epoch DESC
             LIMIT 1",
        )
        .bind(org_id)
        .fetch_optional(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("active_engagement_binding failed: {e}")))?;
        Ok(row.map(|r| ActivePartnerEngagement {
            partner_firm_id: r.get("partner_firm_id"),
            grant_id: r.get("grant_id"),
            engagement_epoch: r.get("engagement_epoch"),
        }))
    }

    /// Server-side Control Plane check verifying BOTH `cp_tenant_account.owner_identity_id = actor_id`
    /// AND `cp_org_eio_verification.egrul_verified = TRUE` for `(org_id, actor_id)`.
    pub async fn verify_owner_and_eio(
        &self,
        org_id: &str,
        actor_id: &str,
    ) -> Result<bool, PartnerError> {
        let verified: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1
                 FROM aifina_cp.cp_tenant_placement p
                 JOIN aifina_cp.cp_tenant_account a ON a.id = p.tenant_account_id
                 JOIN aifina_cp.cp_org_eio_verification e
                   ON e.org_id = p.org_id AND e.identity_id = a.owner_identity_id
                 WHERE p.org_id = $1
                   AND a.owner_identity_id = $2
                   AND e.egrul_verified = TRUE
             )",
        )
        .bind(org_id)
        .bind(actor_id)
        .fetch_one(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("verify_owner_and_eio failed: {e}")))?;
        Ok(verified)
    }

    /// Atomically initiates or replays a Control Plane client handover with explicit
    /// expected engagement binding (`partner_firm_id`, `grant_id`, `engagement_epoch`, `intent`)
    /// verified under the org's `cp_tenant_placement` row lock.
    pub async fn initiate_cp_handover_bound(
        &self,
        req: &HandoverRequest,
        binding: &HandoverIntentBinding,
    ) -> Result<HandoverInitiationOutcome, PartnerError> {
        let handover_id = aifina_core::PrefixedUlid::generate("hnd")
            .map_err(|e| PartnerError::Backend(format!("ULID failed: {e}")))?
            .as_str()
            .to_owned();
        let mchd_task_id = aifina_core::PrefixedUlid::generate("tsk")
            .map_err(|e| PartnerError::Backend(format!("ULID failed: {e}")))?
            .as_str()
            .to_owned();

        let row = sqlx::query(
            "SELECT out_handover_id, out_org_id, out_tenant_account_id,
                    out_partner_firm_id, out_revoked_grant_id,
                    out_old_engagement_epoch, out_new_engagement_epoch,
                    out_mchd_revoke_task_id, out_mchd_task_status,
                    out_pod_revoked, out_kek_rewrapped,
                    out_direct_axlic_id, out_status, out_is_replay
             FROM aifina_cp.cp_initiate_client_handover($1, $2, $3, $4, $5, $6, $7, $8, $9)",
        )
        .bind(&handover_id)
        .bind(&req.org_id)
        .bind(&req.actor_id)
        .bind(&mchd_task_id)
        .bind(&req.idempotency_key)
        .bind(&binding.expected_partner_firm_id)
        .bind(&binding.expected_grant_id)
        .bind(binding.expected_engagement_epoch)
        .bind(&binding.intent)
        .fetch_one(&self.cp_pool)
        .await
        .map_err(|e| {
            if let sqlx::Error::Database(ref db_err) = e {
                return map_cp_handover_sqlstate(db_err.code().as_deref(), db_err.message());
            }
            PartnerError::Backend(format!("cp_initiate_client_handover failed: {e}"))
        })?;

        Ok(HandoverInitiationOutcome {
            record: DurableHandoverRecord {
                handover_id: row.get("out_handover_id"),
                org_id: row.get("out_org_id"),
                tenant_account_id: row.get("out_tenant_account_id"),
                partner_firm_id: row.get("out_partner_firm_id"),
                revoked_grant_id: row.get("out_revoked_grant_id"),
                old_engagement_epoch: row.get("out_old_engagement_epoch"),
                new_engagement_epoch: row.get("out_new_engagement_epoch"),
                mchd_revoke_task_id: row.get("out_mchd_revoke_task_id"),
                mchd_task_status: row.get("out_mchd_task_status"),
                pod_revoked: row.get("out_pod_revoked"),
                kek_rewrapped: row.get("out_kek_rewrapped"),
                direct_axlic_id: row.get("out_direct_axlic_id"),
                status: row.get("out_status"),
            },
            is_idempotent_replay: row.get("out_is_replay"),
        })
    }

    /// Reads an already-committed Control Plane handover record by exact `(org_id, idempotency_key)`
    /// for failure recovery without mutating state.
    pub async fn read_handover_by_key(
        &self,
        org_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<DurableHandoverRecord>, PartnerError> {
        let row = sqlx::query(
            "SELECT handover_id, org_id, tenant_account_id, partner_firm_id, revoked_grant_id,
                    old_engagement_epoch, new_engagement_epoch, mchd_revoke_task_id,
                    mchd_task_status, pod_revoked, kek_rewrapped, direct_axlic_id, status
             FROM aifina_cp.cp_partner_handover
             WHERE org_id = $1 AND idempotency_key = $2",
        )
        .bind(org_id)
        .bind(idempotency_key)
        .fetch_optional(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("read_handover_by_key failed: {e}")))?;

        Ok(row.map(|r| DurableHandoverRecord {
            handover_id: r.get("handover_id"),
            org_id: r.get("org_id"),
            tenant_account_id: r.get("tenant_account_id"),
            partner_firm_id: r.get("partner_firm_id"),
            revoked_grant_id: r.get("revoked_grant_id"),
            old_engagement_epoch: r.get("old_engagement_epoch"),
            new_engagement_epoch: r.get("new_engagement_epoch"),
            mchd_revoke_task_id: r.get("mchd_revoke_task_id"),
            mchd_task_status: r.get("mchd_task_status"),
            pod_revoked: r.get("pod_revoked"),
            kek_rewrapped: r.get("kek_rewrapped"),
            direct_axlic_id: r.get("direct_axlic_id"),
            status: r.get("status"),
        }))
    }

    /// Lists persisted outbox tasks for a committed handover in deterministic step order.
    pub async fn read_handover_outbox_steps(
        &self,
        handover_id: &str,
    ) -> Result<Vec<HandoverOutboxStep>, PartnerError> {
        let rows = sqlx::query(
            "SELECT step_name, status, new_engagement_epoch
             FROM aifina_cp.cp_partner_handover_outbox
             WHERE handover_id = $1
             ORDER BY step_name ASC",
        )
        .bind(handover_id)
        .fetch_all(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("read_handover_outbox_steps failed: {e}")))?;

        Ok(rows
            .into_iter()
            .map(|r| HandoverOutboxStep {
                step_name: r.get("step_name"),
                status: r.get("status"),
                new_engagement_epoch: r.get("new_engagement_epoch"),
            })
            .collect())
    }

    async fn verify_cp_handover_target(
        &self,
        record: &DurableHandoverRecord,
    ) -> Result<(), PartnerError> {
        let row = sqlx::query(
            "SELECT handover_id, org_id, tenant_account_id, partner_firm_id, revoked_grant_id,
                    old_engagement_epoch, new_engagement_epoch, mchd_revoke_task_id,
                    mchd_task_status, pod_revoked, kek_rewrapped, direct_axlic_id, status
             FROM aifina_cp.cp_partner_handover
             WHERE handover_id = $1",
        )
        .bind(&record.handover_id)
        .fetch_optional(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("verify_cp_handover_target failed: {e}")))?;

        let Some(r) = row else {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{}` not found in Control Plane",
                record.handover_id
            )));
        };

        let actual = DurableHandoverRecord {
            handover_id: r.get("handover_id"),
            org_id: r.get("org_id"),
            tenant_account_id: r.get("tenant_account_id"),
            partner_firm_id: r.get("partner_firm_id"),
            revoked_grant_id: r.get("revoked_grant_id"),
            old_engagement_epoch: r.get("old_engagement_epoch"),
            new_engagement_epoch: r.get("new_engagement_epoch"),
            mchd_revoke_task_id: r.get("mchd_revoke_task_id"),
            mchd_task_status: r.get("mchd_task_status"),
            pod_revoked: r.get("pod_revoked"),
            kek_rewrapped: r.get("kek_rewrapped"),
            direct_axlic_id: r.get("direct_axlic_id"),
            status: r.get("status"),
        };
        handover_target_matches(&actual, record)?;

        let outbox_exists: bool = sqlx::query_scalar(
            "SELECT EXISTS (
                 SELECT 1
                 FROM aifina_cp.cp_partner_handover_outbox
                 WHERE handover_id = $1
                   AND new_engagement_epoch = $2
                   AND step_name = 'POD_REVOKE'
             )",
        )
        .bind(&record.handover_id)
        .bind(record.new_engagement_epoch)
        .fetch_one(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("verify POD_REVOKE outbox failed: {e}")))?;
        if !outbox_exists {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{}` epoch {} missing POD_REVOKE outbox task",
                record.handover_id, record.new_engagement_epoch
            )));
        }
        Ok(())
    }

    /// Executes and commits ONLY the Data Plane pod TX2 `POD_REVOKE` step after verifying the
    /// authoritative Control Plane handover binding. Safe to replay when CP acknowledgement is
    /// lost after pod commit: `(handover_id, new_engagement_epoch, 'POD_REVOKE')` is idempotent.
    pub async fn execute_pod_revoke_step(
        &self,
        record: &DurableHandoverRecord,
    ) -> Result<PodRevokeOutcome, PartnerError> {
        self.verify_cp_handover_target(record).await?;

        let route = self
            .placement_router
            .resolve(&record.org_id)
            .await
            .map_err(|e| PartnerError::Backend(format!("resolve route failed: {e}")))?;
        let rw_pool = self
            .placement_router
            .rw_pool_for_pod(&route.pod_id)
            .ok_or_else(|| {
                PartnerError::Backend(format!("no rw pool for pod `{}`", route.pod_id))
            })?;

        let cp_tid = self
            .placement_router
            .lookup_tenant_id_for_org(&record.org_id)
            .await
            .map_err(|e| PartnerError::Backend(format!("lookup tenant_id failed: {e}")))?;
        let tenant_id =
            resolve_pod_tenant_id(cp_tid.as_deref(), &record.tenant_account_id, &record.org_id)?;

        let pctx = TenantPrologueCtx {
            tenant_id: tenant_id.clone(),
            org_id: record.org_id.clone(),
            actor_id: "sys:handover".to_owned(),
            active_persona: "OWNER".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            sandbox: false,
            placement_epoch: route.placement_epoch,
        };

        let mut ttx = begin_write_tx(&rw_pool, &pctx)
            .await
            .map_err(|e| PartnerError::Backend(format!("begin_write_tx failed: {e}")))?;

        let grants_res = sqlx::query(
            "UPDATE public.agt_autonomy_grants
             SET status = 'REVOKED', revoked_at = now()
             WHERE org_id = $1
               AND issuer_engagement_id = $2
               AND engagement_epoch < $3
               AND status = 'ACTIVE'",
        )
        .bind(&record.org_id)
        .bind(&record.revoked_grant_id)
        .bind(record.new_engagement_epoch)
        .execute(ttx.conn())
        .await
        .map_err(|e| PartnerError::Backend(format!("revoke agt_autonomy_grants failed: {e}")))?;

        let tokens_res = sqlx::query(
            "UPDATE public.partner_confirmation_tokens
             SET status = 'INVALIDATED', invalidated_at = now()
             WHERE org_id = $1
               AND engagement_epoch < $2
               AND status = 'PREPARED'",
        )
        .bind(&record.org_id)
        .bind(record.new_engagement_epoch)
        .execute(ttx.conn())
        .await
        .map_err(|e| {
            PartnerError::Backend(format!("invalidate confirmation tokens failed: {e}"))
        })?;

        let step_res = sqlx::query(
            "INSERT INTO public.partner_handover_step_log
             (handover_id, tenant_id, org_id, engagement_epoch, step_name, result_jcs)
             VALUES ($1, $2, $3, $4, 'POD_REVOKE', '{\"ok\":true}')
             ON CONFLICT (handover_id, engagement_epoch, step_name) DO NOTHING",
        )
        .bind(&record.handover_id)
        .bind(&tenant_id)
        .bind(&record.org_id)
        .bind(record.new_engagement_epoch)
        .execute(ttx.conn())
        .await
        .map_err(|e| PartnerError::Backend(format!("insert handover step log failed: {e}")))?;

        ttx.commit()
            .await
            .map_err(|e| PartnerError::Backend(format!("pod TX2 commit failed: {e}")))?;

        Ok(PodRevokeOutcome {
            tenant_id,
            revoked_grants: grants_res.rows_affected(),
            invalidated_tokens: tokens_res.rows_affected(),
            step_logged: step_res.rows_affected() == 1,
        })
    }

    /// Atomically marks `POD_REVOKE` completed in both `cp_partner_handover` and
    /// `cp_partner_handover_outbox` for the exact `(handover_id, org_id, revoked_grant_id, epoch)`.
    pub async fn mark_cp_pod_revoked(
        &self,
        record: &DurableHandoverRecord,
    ) -> Result<(), PartnerError> {
        let mut tx =
            self.cp_pool.begin().await.map_err(|e| {
                PartnerError::Backend(format!("begin CP pod_revoked tx failed: {e}"))
            })?;

        let h_res = sqlx::query(
            "UPDATE aifina_cp.cp_partner_handover
             SET pod_revoked = TRUE
             WHERE handover_id = $1
               AND org_id = $2
               AND tenant_account_id = $3
               AND partner_firm_id = $4
               AND revoked_grant_id = $5
               AND old_engagement_epoch = $6
               AND new_engagement_epoch = $7",
        )
        .bind(&record.handover_id)
        .bind(&record.org_id)
        .bind(&record.tenant_account_id)
        .bind(&record.partner_firm_id)
        .bind(&record.revoked_grant_id)
        .bind(record.old_engagement_epoch)
        .bind(record.new_engagement_epoch)
        .execute(&mut *tx)
        .await
        .map_err(|e| PartnerError::Backend(format!("mark pod_revoked failed: {e}")))?;
        if h_res.rows_affected() != 1 {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{}` target mismatch while marking pod_revoked",
                record.handover_id
            )));
        }

        let o_res = sqlx::query(
            "UPDATE aifina_cp.cp_partner_handover_outbox
             SET status = 'COMPLETED', result_jcs = '{\"ok\":true}', completed_at = COALESCE(completed_at, now())
             WHERE handover_id = $1 AND new_engagement_epoch = $2 AND step_name = 'POD_REVOKE'",
        )
        .bind(&record.handover_id)
        .bind(record.new_engagement_epoch)
        .execute(&mut *tx)
        .await
        .map_err(|e| {
            PartnerError::Backend(format!("update handover outbox POD_REVOKE failed: {e}"))
        })?;
        if o_res.rows_affected() != 1 {
            return Err(PartnerError::StaleEngagementConflict(format!(
                "handover `{}` epoch {} missing POD_REVOKE outbox task while marking completed",
                record.handover_id, record.new_engagement_epoch
            )));
        }

        tx.commit()
            .await
            .map_err(|e| PartnerError::Backend(format!("commit CP pod_revoked tx failed: {e}")))?;
        Ok(())
    }
}

impl PartnerHandoverRepository for PgPartnerHandoverRepository {
    fn initiate_cp_handover<'a>(
        &'a self,
        req: &'a HandoverRequest,
    ) -> BoxFuture<'a, Result<DurableHandoverRecord, PartnerError>> {
        let binding = HANDOVER_INTENT_BINDING
            .try_with(Clone::clone)
            .unwrap_or_default();
        Box::pin(async move {
            self.initiate_cp_handover_bound(req, &binding)
                .await
                .map(|outcome| outcome.record)
        })
    }

    fn execute_pod_cutover<'a>(
        &'a self,
        record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            self.execute_pod_revoke_step(record).await?;
            self.mark_cp_pod_revoked(record).await
        })
    }

    fn rewrap_org_kek<'a>(
        &'a self,
        record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            sqlx::query(
                "UPDATE aifina_cp.cp_partner_handover
                 SET kek_rewrapped = TRUE
                 WHERE handover_id = $1",
            )
            .bind(&record.handover_id)
            .execute(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("mark kek_rewrapped failed: {e}")))?;

            sqlx::query(
                "UPDATE aifina_cp.cp_partner_handover_outbox
                 SET status = 'COMPLETED', result_jcs = '{\"rewrapped\":true}', completed_at = COALESCE(completed_at, now())
                 WHERE handover_id = $1 AND new_engagement_epoch = $2 AND step_name = 'KEK_REWRAP'",
            )
            .bind(&record.handover_id)
            .bind(record.new_engagement_epoch)
            .execute(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("update handover outbox KEK_REWRAP failed: {e}")))?;
            Ok(())
        })
    }

    fn complete_handover<'a>(
        &'a self,
        handover_id: &'a str,
        direct_axlic_id: &'a str,
        signed_envelope_jcs: &'a str,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
            sqlx::query(
                "UPDATE aifina_cp.cp_partner_handover
                 SET direct_axlic_id = $2,
                     direct_axlic_jcs = $3,
                     status = 'COMPLETED',
                     completed_at = COALESCE(completed_at, now())
                 WHERE handover_id = $1",
            )
            .bind(handover_id)
            .bind(direct_axlic_id)
            .bind(signed_envelope_jcs)
            .execute(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("complete_handover failed: {e}")))?;

            sqlx::query(
                "UPDATE aifina_cp.cp_partner_handover_outbox
                 SET status = 'COMPLETED', result_jcs = $2, completed_at = COALESCE(completed_at, now())
                 WHERE handover_id = $1 AND step_name = 'DIRECT_AXLIC_ISSUE'",
            )
            .bind(handover_id)
            .bind(signed_envelope_jcs)
            .execute(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("update handover outbox DIRECT_AXLIC_ISSUE failed: {e}")))?;
            Ok(())
        })
    }
}

/// Production PostgreSQL Control Plane implementation of [`HandoverTarifflerSnapshotProvider`].
/// Reads verified signed `TarifflerSignedSnapshotV1` envelopes persisted in
/// `aifina_cp.cp_handover_tariffler_snapshot` (fails closed when missing).
#[derive(Clone)]
pub struct PgHandoverTarifflerSnapshotProvider {
    cp_pool: PgPool,
}

impl PgHandoverTarifflerSnapshotProvider {
    /// Creates a new [`PgHandoverTarifflerSnapshotProvider`] backed by `aifina_cp`.
    #[must_use]
    pub fn new(cp_pool: PgPool) -> Self {
        Self { cp_pool }
    }

    /// Upserts a signed Tariffler snapshot into `aifina_cp.cp_handover_tariffler_snapshot`.
    pub async fn upsert_snapshot(
        cp_pool: &PgPool,
        tenant_account_id: &str,
        snapshot: &TarifflerSignedSnapshotV1,
    ) -> Result<(), PartnerError> {
        let jcs = aifina_core::canonicalize_jcs_string(snapshot)
            .map_err(|e| PartnerError::Backend(format!("tariffler snapshot JCS failed: {e}")))?;
        sqlx::query(
            "INSERT INTO aifina_cp.cp_handover_tariffler_snapshot (tenant_account_id, snapshot_jcs, updated_at)
             VALUES ($1, $2, now())
             ON CONFLICT (tenant_account_id) DO UPDATE SET
                 snapshot_jcs = EXCLUDED.snapshot_jcs,
                 updated_at = now()",
        )
        .bind(tenant_account_id)
        .bind(&jcs)
        .execute(cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("upsert handover tariffler snapshot failed: {e}")))?;
        Ok(())
    }
}

impl HandoverTarifflerSnapshotProvider for PgHandoverTarifflerSnapshotProvider {
    fn snapshot_for_handover<'a>(
        &'a self,
        record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<TarifflerSignedSnapshotV1, PartnerError>> {
        Box::pin(async move {
            let row = sqlx::query(
                "SELECT snapshot_jcs
                 FROM aifina_cp.cp_handover_tariffler_snapshot
                 WHERE tenant_account_id = $1",
            )
            .bind(&record.tenant_account_id)
            .fetch_optional(&self.cp_pool)
            .await
            .map_err(|e| {
                PartnerError::Backend(format!("query cp_handover_tariffler_snapshot failed: {e}"))
            })?;

            let Some(r) = row else {
                return Err(PartnerError::Backend(format!(
                    "no signed Tariffler handover snapshot stored in CP for account `{}`",
                    record.tenant_account_id
                )));
            };
            let raw: String = r.get("snapshot_jcs");
            serde_json::from_str::<TarifflerSignedSnapshotV1>(&raw).map_err(|e| {
                PartnerError::Backend(format!("invalid Tariffler snapshot JSON in CP: {e}"))
            })
        })
    }
}
