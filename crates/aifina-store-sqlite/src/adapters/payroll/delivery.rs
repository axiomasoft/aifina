//! Durable local EFS-1 reservations. No SQLite transaction spans a gateway call.

use crate::{
    licensing::{SqliteEntitlementStore, state::SqliteLicenseReject},
    standalone_db_opener::SqliteLifecycleHost,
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
        let mut tx = self
            .host
            .begin_immediate_write()
            .await
            .map_err(super::db_err)?;
        aifina_ports::DualDbSqlTx::verify_org(&mut tx, self.ctx).await?;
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
            let tx = self
                .host
                .begin_immediate_write()
                .await
                .map_err(super::db_err)?;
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
            let tx = self
                .host
                .begin_immediate_write()
                .await
                .map_err(super::db_err)?;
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
