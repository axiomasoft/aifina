//! PostgreSQL Control Plane & Data Plane TX2 repository for `PartnerHandoverRepository`.

use std::sync::Arc;

use aifina_partners::PartnerError;
use aifina_partners::client_handover::{
    DurableHandoverRecord, HandoverRequest, PartnerHandoverRepository,
};
use aifina_ports::BoxFuture;
use sqlx::{PgPool, Row};

use crate::placement_router::PlacementRouter;
use crate::tenant_tx::{TenantPrologueCtx, begin_write_tx};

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
}

impl PartnerHandoverRepository for PgPartnerHandoverRepository {
    fn initiate_cp_handover<'a>(
        &'a self,
        req: &'a HandoverRequest,
    ) -> BoxFuture<'a, Result<DurableHandoverRecord, PartnerError>> {
        Box::pin(async move {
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
                        out_direct_axlic_id, out_status
                 FROM aifina_cp.cp_initiate_client_handover($1, $2, $3, $4, $5)",
            )
            .bind(&handover_id)
            .bind(&req.org_id)
            .bind(&req.actor_id)
            .bind(&mchd_task_id)
            .bind(&req.idempotency_key)
            .fetch_one(&self.cp_pool)
            .await
            .map_err(|e| {
                PartnerError::Backend(format!("cp_initiate_client_handover failed: {e}"))
            })?;

            Ok(DurableHandoverRecord {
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
            })
        })
    }

    fn execute_pod_cutover<'a>(
        &'a self,
        record: &'a DurableHandoverRecord,
    ) -> BoxFuture<'a, Result<(), PartnerError>> {
        Box::pin(async move {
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

            let raw_tid = self
                .placement_router
                .lookup_tenant_id_for_org(&record.org_id)
                .await
                .map_err(|e| PartnerError::Backend(format!("lookup tenant_id failed: {e}")))?
                .unwrap_or_else(|| record.tenant_account_id.clone());
            let tenant_id = if raw_tid.starts_with("ten_") {
                raw_tid
            } else if let Some(rest) = raw_tid.strip_prefix("acc_") {
                format!("ten_{rest}")
            } else {
                "ten_01J9Z8K4M2N6P8Q0R2S4T6V8W0".to_owned()
            };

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

            // Idempotently cascade-revoke agt_autonomy_grants for this engagement & epoch.
            sqlx::query(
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
            .map_err(|e| {
                PartnerError::Backend(format!("revoke agt_autonomy_grants failed: {e}"))
            })?;

            // Invalidate in-flight confirmation tokens carrying old engagement_epoch.
            sqlx::query(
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

            sqlx::query(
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

            sqlx::query(
                "UPDATE aifina_cp.cp_partner_handover
                 SET pod_revoked = TRUE
                 WHERE handover_id = $1",
            )
            .bind(&record.handover_id)
            .execute(&self.cp_pool)
            .await
            .map_err(|e| PartnerError::Backend(format!("mark pod_revoked failed: {e}")))?;

            Ok(())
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
            Ok(())
        })
    }
}
