//! PostgreSQL 19 RU regimes CQRS adapters, Stage 8 WASM hook, outbox relay, and `0015` migration.

pub use aifina_store_sqlite::engines::regimes::{command_ability, query_ability};

use aifina_core::{
    OrgId, PrefixedUlid, ProblemDetails, TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_ledger::domain::month_close::stages_tax::CurrentProfitTaxPlan;
use aifina_ports::sql::DualDbSqlTx;
use aifina_ports::{OutboxEvent, QueryPage};
use aifina_store_sqlite::engines::regimes::{
    AusnOutboxRelayStore, RuRegimesDriver, map_regime_wasm_err,
    osno_close_adapter::{Stage8CloseInput, resolve_stage_8_osno_plan},
    outbox_from_tuple,
};
use aifina_store_sqlite::engines::vat::{
    codec::map_db_error,
    row_codec::{SqlParam, SqlRow},
    sql_repo::VatSqlDriver,
};
use aifina_tax_host::tax_pack_host::TaxPackHost;
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgConnection, PgPool};

use crate::adapters::ru_vat::driver::PgVatDriver;
use crate::{PgStoreError, placement_router::PlacementRouter, token_bucket::PerOrgTokenBucket};

fn pg_be(e: impl std::fmt::Display) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}

/// Applies the 3 RU regimes tables, Paired FORCE RLS `TO axioma_app`, and CDC triggers idempotently.
pub async fn migrate(pool: &PgPool) -> Result<(), PgStoreError> {
    let mut tx = pool.begin().await.map_err(pg_be)?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320040401)")
        .execute(&mut *tx)
        .await
        .map_err(pg_be)?;
    let ddl = aifina_schema_gen::ru_regimes_tables::upgrade_sql(true).map_err(pg_be)?;
    sqlx::raw_sql(AssertSqlSafe(ddl))
        .execute(&mut *tx)
        .await
        .map_err(pg_be)?;
    sqlx::raw_sql(crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL)
        .execute(&mut *tx)
        .await
        .map_err(pg_be)?;
    tx.commit().await.map_err(pg_be)
}

struct PgRegimesDriver<'a> {
    conn: &'a mut PgConnection,
    ctx: &'a TenantCtx,
}

impl RuRegimesDriver for PgRegimesDriver<'_> {
    fn org_id(&self) -> &OrgId {
        &self.ctx.org_id
    }
    fn tenant_id(&self) -> &TenantId {
        &self.ctx.tenant_id
    }
    async fn exec(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<u64, ProblemDetails> {
        PgVatDriver::with_ctx(self.conn, self.ctx, "")
            .exec(sql, args)
            .await
    }
    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        PgVatDriver::with_ctx(self.conn, self.ctx, "")
            .fetch_all(sql, args)
            .await
    }
    async fn enqueue_outbox(&mut self, event: OutboxEvent) -> Result<(), ProblemDetails> {
        crate::outbox::enqueue_outbox_event_on_conn(self.conn, &event)
            .await
            .map_err(|e| e.to_problem_details())
    }
    async fn run_wasm(
        &mut self,
        wasm: &[u8],
        digest: &str,
        proc_code: &str,
        batch: &str,
        now: i64,
    ) -> Result<String, ProblemDetails> {
        let mut h = TaxPackHost::from_verified_source(wasm, digest, self.ctx.org_id.as_str(), now)?;
        h.run_period_procedure_jcs(proc_code, batch)
            .map_err(|e| map_regime_wasm_err(&e.detail))
    }
}

/// Dispatches a registered `ru.regimes.*` command inside the caller's admitted PG `TenantTx`.
pub async fn command(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idem: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    let Some(ab) = command_ability(key) else {
        return Ok(None);
    };
    aifina_tax::adapters::dispatch::authorize(ctx, Some(ab), false)?;
    crate::adapters::tax::verify_org(conn, ctx)
        .await
        .map_err(|e| e.to_problem_details())?;
    // Serialize the status read and upsert even when no draft exists yet.
    if key == "ru.regimes.ausn.settle"
        && let (Some(unit), Some(month)) = (
            payload["filing_unit_id"].as_str(),
            payload["period_month"].as_str(),
        )
    {
        crate::adapters::tax::transaction::Transaction(conn)
            .lock_entity(ctx.org_id.as_str(), &format!("ausn:{unit}:{month}"))
            .await?;
    }
    let raw = canonicalize_jcs_string(payload).map_err(map_db_error)?;
    aifina_store_sqlite::engines::regimes::dispatch(
        &mut PgRegimesDriver { conn, ctx },
        key,
        &raw,
        idem,
        now,
    )
    .await
}

/// Executes a registered `ru.regimes.*` semantic query inside a tenant-scoped PG read transaction.
pub async fn query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, query_ability(key), false)?;
    crate::adapters::tax::verify_org(conn, ctx)
        .await
        .map_err(|e| e.to_problem_details())?;
    let data = aifina_store_sqlite::engines::regimes::query(
        &mut PgRegimesDriver { conn, ctx },
        key,
        filters,
    )
    .await?;
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

pub(crate) async fn try_resolve_stage_8_wasm(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    inp: Stage8CloseInput<'_>,
) -> Result<Option<CurrentProfitTaxPlan>, ProblemDetails> {
    resolve_stage_8_osno_plan(&mut PgRegimesDriver { conn, ctx }, inp).await
}

/// Post-commit PostgreSQL `sys_outbox` relay store using short 8-GUC `TenantTx` transactions.
pub struct PgAusnOutboxRelay<'a>(&'a PlacementRouter, &'a PerOrgTokenBucket, &'a TenantCtx);

impl<'a> PgAusnOutboxRelay<'a> {
    /// Creates a tenant-scoped post-commit outbox relay over [`PlacementRouter`].
    #[must_use]
    pub const fn new(
        router: &'a PlacementRouter,
        admission: &'a PerOrgTokenBucket,
        ctx: &'a TenantCtx,
    ) -> Self {
        Self(router, admission, ctx)
    }
}

impl AusnOutboxRelayStore for PgAusnOutboxRelay<'_> {
    async fn load_pending_events(
        &mut self,
        org_id: &OrgId,
        topic: &str,
    ) -> Result<Vec<OutboxEvent>, ProblemDetails> {
        let (oid, top) = (org_id.as_str().to_owned(), topic.to_owned());
        let (rows, _) = self.0.execute_consistent_read(self.2, self.2.visible_direction_ids.as_str(), self.2.read_sensitive, None, 500, move |tx| {
            let (oid, top) = (oid.clone(), top.clone());
            Box::pin(async move {
                let recs: Vec<(String, String, String, String, i64)> = sqlx::query_as("SELECT event_id,org_id,topic,payload_jcs,occurred_at_ms FROM public.sys_outbox WHERE org_id=$1 AND topic=$2 AND status='PENDING' ORDER BY occurred_at_ms ASC, event_id ASC")
                    .bind(&oid).bind(&top).fetch_all(tx.conn()).await.map_err(pg_be)?;
                recs.into_iter().map(|t| outbox_from_tuple(t).map_err(PgStoreError::Metadata)).collect()
            })
        }).await.map_err(|e| e.to_problem_details())?;
        Ok(rows)
    }

    async fn mark_event_sent(
        &mut self,
        org_id: &OrgId,
        event_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        let (oid, eid) = (org_id.as_str().to_owned(), event_id.as_str().to_owned());
        self.0.execute_fenced_write(self.2, self.1, self.2.visible_direction_ids.as_str(), self.2.read_sensitive, move |tx| {
            let (oid, eid) = (oid.clone(), eid.clone());
            Box::pin(async move {
                sqlx::query("UPDATE public.sys_outbox SET status='SENT' WHERE org_id=$1 AND event_id=$2 AND status='PENDING'").bind(&oid).bind(&eid).execute(tx.conn()).await.map_err(pg_be)?;
                Ok(())
            })
        }).await.map(|_| ()).map_err(|e| e.to_problem_details())
    }
}
