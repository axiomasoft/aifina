//! Short tenant transactions reserving EFS-1 delivery and preserving provider acknowledgement.

use crate::{
    PgEntitlementStore, PgStoreError, PlacementRouter, TenantPrologueCtx, TenantTx, begin_write_tx,
    current_pg_sandbox_mode,
};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    BoxFuture,
    ports::payroll::{Efs1DeliveryClaim, Efs1DeliveryClaims, Efs1DeliveryConfirmation},
};
use serde_json::Value;
use sqlx::PgPool;

pub(crate) struct PgDeliveryClaims<'a> {
    pool: PgPool,
    prologue: TenantPrologueCtx,
    ctx: &'a TenantCtx,
    key: &'a str,
}

impl<'a> PgDeliveryClaims<'a> {
    pub(crate) async fn new(
        router: &PlacementRouter,
        ctx: &'a TenantCtx,
        key: &'a str,
    ) -> Result<Self, ProblemDetails> {
        let route = router
            .resolve(ctx.org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let prologue = TenantPrologueCtx::from_verified_tenant_ctx(
            ctx,
            route.placement_epoch,
            current_pg_sandbox_mode(),
        )
        .map_err(|e| e.to_problem_details())?;
        Ok(Self {
            pool: route.rw_pool,
            prologue,
            ctx,
            key,
        })
    }

    async fn begin(&self) -> Result<TenantTx<'_>, ProblemDetails> {
        begin_write_tx(&self.pool, &self.prologue)
            .await
            .map_err(|e| e.to_problem_details())
    }

    pub(crate) async fn preflight(
        &self,
        store: Option<&PgEntitlementStore>,
        command: &str,
        payload: &Value,
        now_secs: i64,
    ) -> Result<bool, ProblemDetails> {
        let mut tx = self.begin().await?;
        let org = self.ctx.org_id.as_str();
        let receipt: Option<(String, Option<String>)> = sqlx::query_as(
            "SELECT status, lease_token FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2",
        )
        .bind(org)
        .bind(self.key)
        .fetch_optional(tx.conn())
        .await
        .map_err(super::db_err)?;
        if let Some((status, token)) = receipt {
            if status == "COMPLETED" {
                return Ok(true);
            }
            if !matches!(status.as_str(), "IN_PROGRESS" | "COMMITTING")
                || !token
                    .as_deref()
                    .is_some_and(|t| crate::cqrs_adapters::matches_http_lease(org, self.key, t))
            {
                return Err(PgStoreError::IdempotencyRevisionMismatch(
                    "Payroll egress cannot use another in-progress command lease".into(),
                )
                .to_problem_details());
            }
        }
        let store = store.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Payroll egress requires the entitlement store",
            )
            .with_status(503)
        })?;
        match store
            .enforce_command_in_tx(&mut tx, self.ctx, command, payload, now_secs)
            .await
        {
            Err(PgStoreError::LicenseTamperDetected {
                account_id,
                scope_key,
                hwm,
                reason,
                problem,
            }) => {
                tx.rollback().await.map_err(|e| e.to_problem_details())?;
                store
                    .persist_tamper_for_org(org, &account_id, &scope_key, hwm, &reason, now_secs)
                    .await;
                return Err(problem);
            }
            Err(e) => return Err(e.to_problem_details()),
            Ok(_) => {}
        }
        tx.commit().await.map_err(|e| e.to_problem_details())?;
        Ok(false)
    }
}

impl Efs1DeliveryClaims for PgDeliveryClaims<'_> {
    fn claim<'a>(
        &'a self,
        event: &'a PrefixedUlid,
        container: &'a str,
    ) -> BoxFuture<'a, Result<Efs1DeliveryClaim, ProblemDetails>> {
        Box::pin(async move {
            let mut tx = self.begin().await?;
            let org = self.ctx.org_id.as_str();
            let actor = self.ctx.actor_id.as_str();
            let inserted = sqlx::query(include_str!("../../../sql/payroll/claim_efs1.sql"))
                .bind(org)
                .bind(event.as_str())
                .bind(actor)
                .bind(self.key)
                .bind(container)
                .execute(tx.conn())
                .await
                .map_err(super::db_err)?
                .rows_affected();
            let claim = if inserted == 1 {
                Efs1DeliveryClaim::Acquired
            } else {
                let ack: Option<Option<String>> =
                    sqlx::query_scalar(include_str!("../../../sql/payroll/read_efs1_claim.sql"))
                        .bind(org)
                        .bind(event.as_str())
                        .bind(actor)
                        .bind(self.key)
                        .bind(container)
                        .fetch_optional(tx.conn())
                        .await
                        .map_err(super::db_err)?;
                Efs1DeliveryClaim::from_existing(ack)?
            };
            // Hold the same live PDP/partner guard as TX2 across the reservation commit.
            let _guard = match crate::current_pg_pre_commit_guard() {
                Some(g) => g().await.map_err(|e| e.to_problem_details())?,
                None => Vec::new(),
            };
            tx.commit().await.map_err(|e| e.to_problem_details())?;
            Ok(claim)
        })
    }

    fn acknowledge<'a>(
        &'a self,
        event: &'a PrefixedUlid,
        container: &'a str,
        ack: &'a Efs1DeliveryConfirmation,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let mut tx = self.begin().await?;
            let n = sqlx::query(include_str!("../../../sql/payroll/confirm_efs1.sql"))
                .bind(self.ctx.org_id.as_str())
                .bind(event.as_str())
                .bind(self.ctx.actor_id.as_str())
                .bind(self.key)
                .bind(container)
                .bind(canonicalize_jcs_string(ack).map_err(super::db_err)?)
                .execute(tx.conn())
                .await
                .map_err(super::db_err)?
                .rows_affected();
            if n != 1 {
                return Err(Efs1DeliveryClaim::conflict());
            }
            tx.commit().await.map_err(|e| e.to_problem_details())
        })
    }
}
