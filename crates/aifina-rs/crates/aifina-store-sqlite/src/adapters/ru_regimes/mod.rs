//! SQLite 3.54+ STRICT RU regimes CQRS adapters, Stage 8 WASM hook, outbox relay, and `0015` migration.

#[cfg(test)]
mod tests;

pub use aifina_pack_ru_connector::regimes::{command_ability, query_ability};

use aifina_core::{
    OrgId, PrefixedUlid, ProblemDetails, TenantCtx, TenantId, canonicalize_jcs_string,
};
use aifina_ledger::domain::month_close::stages_tax::CurrentProfitTaxPlan;
use aifina_pack_ru_connector::regimes::{
    AusnOutboxRelayStore, RuRegimesDriver, map_regime_wasm_err,
    osno_close_adapter::{Stage8CloseInput, resolve_stage_8_osno_plan},
    outbox_from_tuple,
};
use aifina_pack_ru_connector::vat::{
    codec::map_db_error as db_err,
    row_codec::{SqlParam, SqlRow},
    sql_repo::VatSqlDriver,
};
use aifina_ports::{OutboxEvent, QueryPage};
use aifina_tax::ports::CountryTaxPackRunner;
use aifina_wasm_host::tax_pack_host::TaxPackHost;
use futures_util::FutureExt;
use rusqlite::{Connection, params};
use serde_json::Value;

use crate::adapters::ru_vat::driver::SqliteVatDriver;
use crate::standalone_db_opener::{SqliteOpenError, verify_foreign_keys_barrier};

/// Applies the 3 RU regimes tables on an active writer transaction, verifying FK integrity.
pub fn migrate(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(SqliteOpenError::Backend(
            "ru_regimes upgrade requires active writer TX".into(),
        ));
    }
    let be = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let sql = aifina_schema_gen::ru_regimes_tables::upgrade_sql(false)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    conn.execute_batch(&sql).map_err(be)?;
    verify_foreign_keys_barrier(conn)
}

struct SqliteRegimesDriver<'a> {
    conn: &'a Connection,
    ctx: &'a TenantCtx,
}

impl RuRegimesDriver for SqliteRegimesDriver<'_> {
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
        SqliteVatDriver::with_ctx(self.conn, self.ctx, "")
            .exec(sql, args)
            .await
    }
    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails> {
        SqliteVatDriver::with_ctx(self.conn, self.ctx, "")
            .fetch_all(sql, args)
            .await
    }
    async fn enqueue_outbox(&mut self, ev: OutboxEvent) -> Result<(), ProblemDetails> {
        self.conn.execute(
            "INSERT INTO sys_outbox (event_id,org_id,topic,payload_jcs,status,occurred_at_ms,created_at_ms) VALUES (?1,?2,?3,?4,'PENDING',?5,?6)",
            params![ev.event_id.as_str(), ev.org_id.as_str(), ev.topic, ev.payload_jcs, ev.occurred_at_utc_ms, ev.occurred_at_utc_ms],
        ).map_err(db_err)?;
        Ok(())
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
        CountryTaxPackRunner::run_period_procedure(&mut h, proc_code, batch)
            .map_err(|e| map_regime_wasm_err(&e.detail))
    }
}

/// Dispatches a registered `ru.regimes.*` command inside the caller's active `LocalImmediateTx`.
pub fn command(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idem: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    let Some(ab) = command_ability(key) else {
        return Ok(None);
    };
    if conn.is_autocommit() {
        return Err(db_err("active transaction required"));
    }
    aifina_tax::adapters::dispatch::authorize(ctx, Some(ab), true)?;
    let raw = canonicalize_jcs_string(payload).map_err(db_err)?;
    let res = aifina_pack_ru_connector::regimes::dispatch(
        &mut SqliteRegimesDriver { conn, ctx },
        key,
        &raw,
        idem,
        now,
    )
    .now_or_never()
    .ok_or_else(|| db_err("async storage call"))??;
    if let Some(ref result) = res {
        let item: Value = serde_json::from_str(result).map_err(db_err)?;
        conn.execute(
            include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
            params![
                ctx.org_id.as_str(),
                ctx.correlation_id.as_str(),
                now,
                idem,
                key,
                item["aggregateId"].as_str(),
                result
            ],
        )
        .map_err(db_err)?;
    }
    Ok(res)
}

/// Executes a registered `ru.regimes.*` semantic query inside a standalone SQLite read snapshot.
pub fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, query_ability(key), true)?;
    let data = aifina_pack_ru_connector::regimes::query(
        &mut SqliteRegimesDriver { conn, ctx },
        key,
        filters,
    )
    .now_or_never()
    .ok_or_else(|| db_err("async query"))??;
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

pub(crate) fn try_resolve_stage_8_wasm(
    conn: &Connection,
    ctx: &TenantCtx,
    inp: Stage8CloseInput<'_>,
) -> Result<Option<CurrentProfitTaxPlan>, ProblemDetails> {
    resolve_stage_8_osno_plan(&mut SqliteRegimesDriver { conn, ctx }, inp)
        .now_or_never()
        .ok_or_else(|| db_err("async stage 8"))?
}

/// Post-commit SQLite `sys_outbox` relay store ensuring `EgressPort` I/O runs outside any DB TX.
pub struct SqliteAusnOutboxRelay<'a>(&'a Connection);

impl<'a> SqliteAusnOutboxRelay<'a> {
    /// Creates a post-commit SQLite outbox relay store.
    #[must_use]
    pub const fn new(conn: &'a Connection) -> Self {
        Self(conn)
    }
}

impl AusnOutboxRelayStore for SqliteAusnOutboxRelay<'_> {
    async fn load_pending_events(
        &mut self,
        org_id: &OrgId,
        topic: &str,
    ) -> Result<Vec<OutboxEvent>, ProblemDetails> {
        if !self.0.is_autocommit() {
            return Err(db_err("outbox relay must run outside active TX"));
        }
        let mut s = self.0.prepare("SELECT event_id,org_id,topic,payload_jcs,occurred_at_ms FROM sys_outbox WHERE org_id=?1 AND topic=?2 AND status='PENDING' ORDER BY occurred_at_ms ASC, event_id ASC").map_err(db_err)?;
        let rows = s
            .query_map(params![org_id.as_str(), topic], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .map_err(db_err)?;
        rows.map(|r| outbox_from_tuple(r.map_err(db_err)?))
            .collect()
    }

    async fn mark_event_sent(
        &mut self,
        org_id: &OrgId,
        event_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails> {
        self.0.execute("UPDATE sys_outbox SET status='SENT' WHERE org_id=?1 AND event_id=?2 AND status='PENDING'", params![org_id.as_str(), event_id.as_str()]).map_err(db_err)?;
        Ok(())
    }
}
