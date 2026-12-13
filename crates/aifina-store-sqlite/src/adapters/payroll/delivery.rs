//! Durable local EFS-1 reservations. No SQLite transaction spans a gateway call.

use crate::{
    licensing::{SqliteEntitlementStore, state::SqliteLicenseReject},
    standalone_db_opener::{LocalImmediateTx, SqliteLifecycleHost},
};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_ports::{
    BoxFuture,
    ports::payroll::{
        Efs1DeliveryClaim, Efs1DeliveryClaims, Efs1DeliveryConfirmation, PayrollCommandHandler,
    },
};
use rusqlite::{OptionalExtension, params};
use serde_json::Value;

#[cfg(test)]
#[path = "statutory_reporting_smoke.rs"]
mod statutory_reporting_smoke;

/// Payroll egress in the opened local organization's encrypted store.
pub struct SqliteDeliveryClaims<'a> {
    host: &'a SqliteLifecycleHost,
    ctx: &'a TenantCtx,
    key: &'a str,
}

impl<'a> SqliteDeliveryClaims<'a> {
    /// Bind each delivery reservation to the authorized command and idempotency scope.
    pub fn new(host: &'a SqliteLifecycleHost, ctx: &'a TenantCtx, key: &'a str) -> Self {
        Self { host, ctx, key }
    }

    async fn begin(&self) -> Result<LocalImmediateTx, ProblemDetails> {
        let mut tx = self
            .host
            .begin_immediate_write()
            .await
            .map_err(super::db_err)?;
        aifina_ports::DualDbSqlTx::verify_org(&mut tx, self.ctx).await?;
        Ok(tx)
    }

    /// Authorize the current role before inspecting completed receipts or admitting a new provider call.
    pub async fn preflight(
        &self,
        handler: &dyn PayrollCommandHandler,
        store: Option<&SqliteEntitlementStore>,
        command: &str,
        payload: &Value,
        now_secs: i64,
    ) -> Result<bool, ProblemDetails> {
        handler.authorize_egress(self.ctx, command)?;
        let tx = self.begin().await?;
        let conn = tx.conn().map_err(super::db_err)?;
        let org = self.ctx.org_id.as_str();
        let done: bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM local_cmd_receipt WHERE org_id=?1 AND idempotency_key=?2)",params![org,self.key],|r| r.get(0)).map_err(super::db_err)?;
        if done {
            return Ok(true);
        }
        let store = store.ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "Payroll egress requires the entitlement store",
            )
            .with_status(503)
        })?;
        match store.enforce_command_on_conn(conn, org, command, payload, now_secs) {
            Err(SqliteLicenseReject::Tamper {
                scope_key,
                hwm,
                reason,
                problem,
            }) => {
                drop(tx);
                let quarantine = self
                    .host
                    .begin_immediate_write()
                    .await
                    .map_err(super::db_err)?;
                SqliteEntitlementStore::persist_tamper_on_conn(
                    quarantine.conn().map_err(super::db_err)?,
                    &scope_key,
                    hwm,
                    &reason,
                    now_secs,
                )?;
                quarantine.commit().map_err(super::db_err)?;
                return Err(problem);
            }
            Err(SqliteLicenseReject::Problem(p)) => return Err(p),
            Ok(_) => {}
        }
        tx.commit().map_err(super::db_err)?;
        Ok(false)
    }
}

impl Efs1DeliveryClaims for SqliteDeliveryClaims<'_> {
    fn claim<'a>(
        &'a self,
        event: &'a PrefixedUlid,
        container: &'a str,
    ) -> BoxFuture<'a, Result<Efs1DeliveryClaim, ProblemDetails>> {
        Box::pin(async move {
            let tx = self.begin().await?;
            let conn = tx.conn().map_err(super::db_err)?;
            let args = params![
                self.ctx.org_id.as_str(),
                event.as_str(),
                self.ctx.actor_id.as_str(),
                self.key,
                container,
                self.ctx.visible_direction_ids
            ];
            let inserted = conn
                .execute(include_str!("../../../sql/payroll/claim_efs1.sql"), args)
                .map_err(super::db_err)?;
            let claim = if inserted == 1 {
                Efs1DeliveryClaim::Acquired
            } else {
                let ack: Option<Option<String>> = conn
                    .query_row(
                        include_str!("../../../sql/payroll/read_efs1_claim.sql"),
                        args,
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(super::db_err)?;
                Efs1DeliveryClaim::from_existing(ack)?
            };
            tx.commit().map_err(super::db_err)?;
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
            let tx = self.begin().await?;
            let n = tx
                .conn()
                .map_err(super::db_err)?
                .execute(
                    include_str!("../../../sql/payroll/confirm_efs1.sql"),
                    params![
                        self.ctx.org_id.as_str(),
                        event.as_str(),
                        self.ctx.actor_id.as_str(),
                        self.key,
                        container,
                        canonicalize_jcs_string(ack).map_err(super::db_err)?
                    ],
                )
                .map_err(super::db_err)?;
            if n != 1 {
                return Err(Efs1DeliveryClaim::conflict());
            }
            tx.commit().map_err(super::db_err)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tenant_tests {
    use super::*;
    use crate::adapters::payroll::calendar_smoke::{Error, fixture, hire};
    use aifina_core::TenantId;

    #[tokio::test]
    async fn delivery_claims_verify_tenant_on_claim_and_acknowledge() -> Result<(), Error> {
        let (_dir, host, ctx) = fixture().await?;
        let tx = host.begin_immediate_write().await?;
        let hired = hire(tx.conn()?, &ctx, "2026-03-06")?;
        tx.commit()?;

        let mut foreign = ctx.clone();
        foreign.tenant_id = TenantId::generate();
        let container = "vault://efs1/2026/tenant-check.xml";
        let ack = Efs1DeliveryConfirmation {
            delivery_receipt_id: "sfr-rcpt-2026-tenant".into(),
            delivery_attestation_hmac: "a".repeat(64),
        };
        let foreign_claims = SqliteDeliveryClaims::new(&host, &foreign, "idem-efs1-tenant");
        let claim_err = foreign_claims
            .claim(&hired.efs1_outbox_id, container)
            .await
            .err()
            .ok_or("foreign tenant must not claim delivery")?;
        assert_eq!(
            (claim_err.status, claim_err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );

        let owner_claims = SqliteDeliveryClaims::new(&host, &ctx, "idem-efs1-tenant");
        assert!(matches!(
            owner_claims.claim(&hired.efs1_outbox_id, container).await?,
            Efs1DeliveryClaim::Acquired
        ));

        let ack_err = foreign_claims
            .acknowledge(&hired.efs1_outbox_id, container, &ack)
            .await
            .err()
            .ok_or("foreign tenant must not acknowledge delivery")?;
        assert_eq!(
            (ack_err.status, ack_err.code.as_str()),
            (403, "aifina.authz.access_denied")
        );

        owner_claims
            .acknowledge(&hired.efs1_outbox_id, container, &ack)
            .await?;
        assert!(matches!(
            owner_claims.claim(&hired.efs1_outbox_id, container).await?,
            Efs1DeliveryClaim::Confirmed(saved) if saved == ack
        ));
        Ok(())
    }
}
