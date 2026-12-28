//! Read-only Control Plane & pod receipt snapshot queries for `I43a` handover progress.

use aifina_partners::PartnerError;
use sqlx::Row;

use super::handover::PgPartnerHandoverRepository;
use super::handover::resolve_pod_tenant_id;
use crate::tenant_tx::{TenantPrologueCtx, begin_read_tx};

/// Outbox step row with persisted `result_jcs` for external receipt verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoverOutboxStepDetail {
    /// Step name (`POD_REVOKE`, `KEK_REWRAP`, `DIRECT_AXLIC_ISSUE`).
    pub step_name: String,
    /// Persisted step status (`PENDING` or `COMPLETED`).
    pub status: String,
    /// Persisted canonical JSON payload (`result_jcs`).
    pub result_jcs: String,
    /// Engagement epoch bound to this step.
    pub new_engagement_epoch: i64,
    /// Number of worker claim attempts recorded for this step.
    pub attempt_count: i32,
}

/// Complete read-only Control Plane snapshot of a handover record and its outbox tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoverStatusSnapshot {
    /// Handover identifier (`hnd_...`).
    pub handover_id: String,
    /// Organization identifier (`org_...`).
    pub org_id: String,
    /// Tenant account identifier (`acc_...`).
    pub tenant_account_id: String,
    /// Terminated partner firm identifier (`prt_...`).
    pub partner_firm_id: String,
    /// Terminated grant identifier (`grt_...`).
    pub revoked_grant_id: String,
    /// Engagement epoch prior to handover.
    pub old_engagement_epoch: i64,
    /// Engagement epoch after handover.
    pub new_engagement_epoch: i64,
    /// Actor identity who initiated the handover.
    pub initiated_by_actor_id: String,
    /// Persisted idempotency key bound to `(org_id, idempotency_key)`.
    pub idempotency_key: String,
    /// Persisted explicit intent (`TERMINATE_PARTNER_HANDOVER`).
    pub intent: String,
    /// External MChD revocation task identifier.
    pub mchd_revoke_task_id: String,
    /// External MChD revocation task status (`MCHD_REVOKE_PENDING` or `MCHD_REVOKED`).
    pub mchd_task_status: String,
    /// Whether `POD_REVOKE` flag is set on `cp_partner_handover`.
    pub pod_revoked: bool,
    /// Whether `KEK_REWRAP` DB flag is set on `cp_partner_handover`.
    pub kek_rewrapped: bool,
    /// Persisted direct `.axlic` envelope ID (if any).
    pub direct_axlic_id: Option<String>,
    /// Persisted `cp_partner_handover.status` (`INITIATED` or `COMPLETED`).
    pub status: String,
    /// Persisted `grace_basis_status` (`GRANTED`, `SUSPENDED_NO_BASIS`, `HOLD_VERIFY_TERM`).
    pub grace_basis_status: String,
    /// Basis start timestamp (Unix seconds UTC).
    pub basis_started_at_secs: Option<i64>,
    /// Handover grace boundary timestamp (Unix seconds UTC).
    pub grace_until_secs: Option<i64>,
    /// Grant-level `handover_grace_until` timestamp (Unix seconds UTC) for cross-check.
    pub grant_grace_secs: Option<i64>,
    /// Paid-through boundary timestamp (Unix seconds UTC) from subscription/E34 basis.
    pub paid_through_secs: Option<i64>,
    /// Persisted outbox rows for `(handover_id, new_engagement_epoch)`.
    pub outbox_steps: Vec<HandoverOutboxStepDetail>,
    /// `true` when returned via fallback "latest history" lookup without an exact key/id match.
    pub is_latest_history_lookup: bool,
}

/// Summary of the `public.cmd_receipt` record registered by `CommandBus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoverCommandReceiptSummary {
    /// Command receipt identifier.
    pub receipt_id: String,
    /// Stored idempotency key (`{key}:cmd`).
    pub idempotency_key: String,
    /// Command type (`partner.client.handover`).
    pub command_type: String,
    /// Receipt status (`IN_PROGRESS`, `COMPLETED`, etc.).
    pub status: String,
    /// HTTP status code recorded in receipt (`None` while `IN_PROGRESS`/`COMMITTING`/`AMBIGUOUS`).
    pub status_code: Option<i64>,
}

impl PgPartnerHandoverRepository {
    /// Reads a read-only handover progress snapshot scoped strictly to `org_id`.
    ///
    /// - When `handover_id` is supplied, matches `h.org_id = $1 AND h.handover_id = $2`.
    /// - Else when `idempotency_key` is supplied, matches `h.org_id = $1 AND h.idempotency_key = $2`.
    /// - Else returns the latest historical handover for `h.org_id = $1` with
    ///   `is_latest_history_lookup = true`.
    pub async fn read_handover_status_snapshot(
        &self,
        org_id: &str,
        idempotency_key: Option<&str>,
        handover_id: Option<&str>,
    ) -> Result<Option<HandoverStatusSnapshot>, PartnerError> {
        let is_latest = handover_id.is_none() && idempotency_key.is_none();
        let row = if let Some(hid) = handover_id {
            sqlx::query(
                "SELECT h.handover_id, h.org_id, h.tenant_account_id, h.partner_firm_id,
                        h.revoked_grant_id, h.old_engagement_epoch, h.new_engagement_epoch,
                        h.initiated_by_actor_id, h.idempotency_key, h.intent,
                        h.mchd_revoke_task_id, h.mchd_task_status,
                        h.pod_revoked, h.kek_rewrapped, h.direct_axlic_id, h.status,
                        h.grace_basis_status,
                        FLOOR(EXTRACT(EPOCH FROM h.basis_started_at))::BIGINT AS basis_started_at_secs,
                        FLOOR(EXTRACT(EPOCH FROM h.grace_until_at))::BIGINT AS grace_until_secs,
                        FLOOR(EXTRACT(EPOCH FROM h.paid_through_at))::BIGINT AS paid_through_secs,
                        FLOOR(EXTRACT(EPOCH FROM g.handover_grace_until))::BIGINT AS grant_grace_secs
                 FROM aifina_cp.cp_partner_handover h
                 LEFT JOIN aifina_cp.cp_partner_client_grant g ON g.id = h.revoked_grant_id
                 WHERE h.org_id = $1 AND h.handover_id = $2",
            )
            .bind(org_id)
            .bind(hid)
            .fetch_optional(&self.cp_pool)
            .await
        } else if let Some(key) = idempotency_key {
            sqlx::query(
                "SELECT h.handover_id, h.org_id, h.tenant_account_id, h.partner_firm_id,
                        h.revoked_grant_id, h.old_engagement_epoch, h.new_engagement_epoch,
                        h.initiated_by_actor_id, h.idempotency_key, h.intent,
                        h.mchd_revoke_task_id, h.mchd_task_status,
                        h.pod_revoked, h.kek_rewrapped, h.direct_axlic_id, h.status,
                        h.grace_basis_status,
                        FLOOR(EXTRACT(EPOCH FROM h.basis_started_at))::BIGINT AS basis_started_at_secs,
                        FLOOR(EXTRACT(EPOCH FROM h.grace_until_at))::BIGINT AS grace_until_secs,
                        FLOOR(EXTRACT(EPOCH FROM h.paid_through_at))::BIGINT AS paid_through_secs,
                        FLOOR(EXTRACT(EPOCH FROM g.handover_grace_until))::BIGINT AS grant_grace_secs
                 FROM aifina_cp.cp_partner_handover h
                 LEFT JOIN aifina_cp.cp_partner_client_grant g ON g.id = h.revoked_grant_id
                 WHERE h.org_id = $1 AND h.idempotency_key = $2",
            )
            .bind(org_id)
            .bind(key)
            .fetch_optional(&self.cp_pool)
            .await
        } else {
            sqlx::query(
                "SELECT h.handover_id, h.org_id, h.tenant_account_id, h.partner_firm_id,
                        h.revoked_grant_id, h.old_engagement_epoch, h.new_engagement_epoch,
                        h.initiated_by_actor_id, h.idempotency_key, h.intent,
                        h.mchd_revoke_task_id, h.mchd_task_status,
                        h.pod_revoked, h.kek_rewrapped, h.direct_axlic_id, h.status,
                        h.grace_basis_status,
                        FLOOR(EXTRACT(EPOCH FROM h.basis_started_at))::BIGINT AS basis_started_at_secs,
                        FLOOR(EXTRACT(EPOCH FROM h.grace_until_at))::BIGINT AS grace_until_secs,
                        FLOOR(EXTRACT(EPOCH FROM h.paid_through_at))::BIGINT AS paid_through_secs,
                        FLOOR(EXTRACT(EPOCH FROM g.handover_grace_until))::BIGINT AS grant_grace_secs
                 FROM aifina_cp.cp_partner_handover h
                 LEFT JOIN aifina_cp.cp_partner_client_grant g ON g.id = h.revoked_grant_id
                 WHERE h.org_id = $1
                 ORDER BY h.created_at DESC, h.new_engagement_epoch DESC
                 LIMIT 1",
            )
            .bind(org_id)
            .fetch_optional(&self.cp_pool)
            .await
        }
        .map_err(|e| PartnerError::Backend(format!("read_handover_status_snapshot failed: {e}")))?;

        let Some(r) = row else {
            return Ok(None);
        };

        let hid: String = r.get("handover_id");
        let new_epoch: i64 = r.get("new_engagement_epoch");
        let step_rows = sqlx::query(
            "SELECT step_name, status, result_jcs, new_engagement_epoch, attempt_count
             FROM aifina_cp.cp_partner_handover_outbox
             WHERE handover_id = $1 AND new_engagement_epoch = $2
             ORDER BY step_name ASC",
        )
        .bind(&hid)
        .bind(new_epoch)
        .fetch_all(&self.cp_pool)
        .await
        .map_err(|e| PartnerError::Backend(format!("read_handover_outbox_detail failed: {e}")))?;

        let outbox_steps = step_rows
            .into_iter()
            .map(|sr| HandoverOutboxStepDetail {
                step_name: sr.get("step_name"),
                status: sr.get("status"),
                result_jcs: sr.get("result_jcs"),
                new_engagement_epoch: sr.get("new_engagement_epoch"),
                attempt_count: sr.get("attempt_count"),
            })
            .collect();

        Ok(Some(HandoverStatusSnapshot {
            handover_id: hid,
            org_id: r.get("org_id"),
            tenant_account_id: r.get("tenant_account_id"),
            partner_firm_id: r.get("partner_firm_id"),
            revoked_grant_id: r.get("revoked_grant_id"),
            old_engagement_epoch: r.get("old_engagement_epoch"),
            new_engagement_epoch: new_epoch,
            initiated_by_actor_id: r.get("initiated_by_actor_id"),
            idempotency_key: r.get("idempotency_key"),
            intent: r.get("intent"),
            mchd_revoke_task_id: r.get("mchd_revoke_task_id"),
            mchd_task_status: r.get("mchd_task_status"),
            pod_revoked: r.get("pod_revoked"),
            kek_rewrapped: r.get("kek_rewrapped"),
            direct_axlic_id: r.get("direct_axlic_id"),
            status: r.get("status"),
            grace_basis_status: r.get("grace_basis_status"),
            basis_started_at_secs: r.get("basis_started_at_secs"),
            grace_until_secs: r.get("grace_until_secs"),
            grant_grace_secs: r.get("grant_grace_secs"),
            paid_through_secs: r.get("paid_through_secs"),
            outbox_steps,
            is_latest_history_lookup: is_latest,
        }))
    }

    /// Reads the `CommandBus` receipt (`{idempotency_key}:cmd`) from the org's pod database
    /// under `FORCE RLS` without mutating state.
    pub async fn read_handover_command_receipt(
        &self,
        org_id: &str,
        tenant_account_id: &str,
        actor_id: &str,
        idempotency_key: &str,
    ) -> Result<Option<HandoverCommandReceiptSummary>, PartnerError> {
        let route = self
            .placement_router
            .resolve(org_id)
            .await
            .map_err(|e| PartnerError::Backend(format!("resolve route failed: {e}")))?;
        let ro_pool = self
            .placement_router
            .rw_pool_for_pod(&route.pod_id)
            .ok_or_else(|| {
                PartnerError::Backend(format!("no pod pool for pod `{}`", route.pod_id))
            })?;
        let cp_tid = self
            .placement_router
            .lookup_tenant_id_for_org(org_id)
            .await
            .map_err(|e| PartnerError::Backend(format!("lookup tenant_id failed: {e}")))?;
        let tenant_id = resolve_pod_tenant_id(cp_tid.as_deref(), tenant_account_id, org_id)?;

        let pctx = TenantPrologueCtx {
            tenant_id,
            org_id: org_id.to_owned(),
            actor_id: actor_id.to_owned(),
            active_persona: "OWNER".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            sandbox: false,
            placement_epoch: route.placement_epoch,
        };
        let mut rtx = begin_read_tx(&ro_pool, &pctx)
            .await
            .map_err(|e| PartnerError::Backend(format!("begin_read_tx failed: {e}")))?;
        let cmd_key = format!("{idempotency_key}:cmd");
        let row = sqlx::query(
            "SELECT id, idempotency_key, command_type, status, status_code
             FROM public.cmd_receipt
             WHERE org_id = $1 AND idempotency_key = $2
             LIMIT 1",
        )
        .bind(org_id)
        .bind(&cmd_key)
        .fetch_optional(rtx.conn())
        .await
        .map_err(|e| PartnerError::Backend(format!("read cmd_receipt failed: {e}")))?;
        let _ = rtx.commit().await;

        let Some(r) = row else {
            return Ok(None);
        };
        let receipt_id: String = r
            .try_get("id")
            .map_err(|e| PartnerError::Backend(format!("decode cmd_receipt.id failed: {e}")))?;
        let idempotency_key: String = r.try_get("idempotency_key").map_err(|e| {
            PartnerError::Backend(format!("decode cmd_receipt.idempotency_key failed: {e}"))
        })?;
        let command_type: String = r.try_get("command_type").map_err(|e| {
            PartnerError::Backend(format!("decode cmd_receipt.command_type failed: {e}"))
        })?;
        let status: String = r
            .try_get("status")
            .map_err(|e| PartnerError::Backend(format!("decode cmd_receipt.status failed: {e}")))?;
        let status_code: Option<i64> = r.try_get("status_code").map_err(|e| {
            PartnerError::Backend(format!("decode cmd_receipt.status_code failed: {e}"))
        })?;

        Ok(Some(HandoverCommandReceiptSummary {
            receipt_id,
            idempotency_key,
            command_type,
            status,
            status_code,
        }))
    }
}
