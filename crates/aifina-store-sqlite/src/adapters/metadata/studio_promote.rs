//! SQLite 3.54+ `STRICT` adapter for 3-phase online `Promote to Code Module` (`cst_* -> plg_*`).

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_schema_gen::promote_ddl::{
    CompiledPromoteDdl, ZeroDowntimeSqlLint, validate_plg_table_name,
};
use aifina_studio::{
    application::custom_report_compiler::{CustomReport, ReportStorageRoute},
    promote::{
        BACKFILL_MAX_BATCH_ROWS, CutoverSnapshot, PromoteStoragePort, PromotedRowPayload,
        PromotionDescriptor, StorageTier, promote_problem, xor_accumulate_row,
    },
};
use rusqlite::{Connection, params};
use serde_json::Value;

const UPSERT_RUN: &str = "INSERT INTO studio_promote_run(org_id,is_sandbox,id,module_key,ir_uid,physical_table_name,promotion_epoch,state,read_from,backfill_watermark_id,xor_sha256_cst,xor_sha256_plg,pre_cutover_xor_sha256,post_cutover_xor_sha256,started_at_ms,cutover_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16) ON CONFLICT(org_id,is_sandbox,id) DO UPDATE SET state=excluded.state,read_from=excluded.read_from,backfill_watermark_id=excluded.backfill_watermark_id,xor_sha256_cst=excluded.xor_sha256_cst,xor_sha256_plg=excluded.xor_sha256_plg,pre_cutover_xor_sha256=excluded.pre_cutover_xor_sha256,post_cutover_xor_sha256=excluded.post_cutover_xor_sha256,cutover_at_ms=excluded.cutover_at_ms";
const UPSERT_MAP: &str = "INSERT INTO ext_physical_name_map(org_id,is_sandbox,module_key,ir_uid,physical_table_name,logical_key,entity_kind,storage_tier,created_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9) ON CONFLICT(org_id,module_key,ir_uid) DO UPDATE SET logical_key=excluded.logical_key,storage_tier=excluded.storage_tier";

/// SQLite `STRICT` implementation of [`PromoteStoragePort`] bound to an active transaction.
pub struct SqliteStudioPromoteStore<'a> {
    conn: &'a Connection,
}
impl<'a> SqliteStudioPromoteStore<'a> {
    /// Wraps an active SQLite `STRICT` connection/transaction.
    #[must_use]
    pub const fn new(conn: &'a Connection) -> Self {
        Self { conn }
    }
}

fn sql_err(e: impl std::fmt::Display) -> ProblemDetails {
    promote_problem(
        500,
        "aifina.promote.sqlite_error",
        e.to_string(),
        "Inspect SQLite tx.",
    )
}

fn extract_money(raw: &str) -> Result<(i64, String, String), ProblemDetails> {
    let val: Value = serde_json::from_str(raw).map_err(sql_err)?;
    let jcs = canonicalize_jcs_string(&val).map_err(sql_err)?;
    let m = val
        .get("fuel_cost_minor")
        .or_else(|| val.get("amount_minor"))
        .or_else(|| val.get("total_minor"));
    if let Some(obj) = m.and_then(Value::as_object) {
        let minor = obj
            .get("minor")
            .and_then(Value::as_str)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| sql_err("bad minor"))?;
        let ccy = obj
            .get("currency")
            .and_then(Value::as_str)
            .unwrap_or("USD")
            .into();
        return Ok((minor, ccy, jcs));
    }
    Ok((0, "USD".into(), jcs))
}

impl PromoteStoragePort for SqliteStudioPromoteStore<'_> {
    fn expand_physical_table(
        &mut self,
        d: &PromotionDescriptor,
        ddl: &CompiledPromoteDdl,
    ) -> Result<(), ProblemDetails> {
        validate_plg_table_name(&d.physical_table_name).map_err(sql_err)?;
        ZeroDowntimeSqlLint::check_sql(&ddl.sqlite_sql).map_err(sql_err)?;
        let exists: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name=?1)",
                [&d.physical_table_name],
                |r| r.get(0),
            )
            .map_err(sql_err)?;
        if !exists {
            self.conn.execute_batch(&ddl.sqlite_sql).map_err(sql_err)?;
        }
        Ok(())
    }

    fn record_promote_state(
        &mut self,
        d: &PromotionDescriptor,
        logical_key: &str,
        entity_kind: &str,
        tier: StorageTier,
    ) -> Result<(), ProblemDetails> {
        let sb = i64::from(d.is_sandbox);
        self.conn
            .execute(
                UPSERT_RUN,
                params![
                    d.org_id,
                    sb,
                    d.run_id,
                    d.module_key,
                    d.ir_uid,
                    d.physical_table_name,
                    d.promotion_epoch,
                    d.phase.as_str(),
                    d.read_from.as_str(),
                    d.backfill_watermark_id,
                    d.xor_sha256_cst.as_slice(),
                    d.xor_sha256_plg.as_slice(),
                    d.pre_cutover_xor_sha256.as_ref().map(<[u8; 32]>::as_slice),
                    d.post_cutover_xor_sha256.as_ref().map(<[u8; 32]>::as_slice),
                    d.started_at_ms,
                    d.cutover_at_ms
                ],
            )
            .map_err(sql_err)?;
        self.conn
            .execute(
                UPSERT_MAP,
                params![
                    d.org_id,
                    sb,
                    d.module_key,
                    d.ir_uid,
                    d.physical_table_name,
                    logical_key,
                    entity_kind,
                    tier.as_str(),
                    d.started_at_ms
                ],
            )
            .map_err(sql_err)?;
        Ok(())
    }

    fn dual_write_record(
        &mut self,
        d: &PromotionDescriptor,
        r: &PromotedRowPayload,
    ) -> Result<(), ProblemDetails> {
        validate_plg_table_name(&d.physical_table_name).map_err(sql_err)?;
        let sb = i64::from(d.is_sandbox);
        self.conn.execute("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6) ON CONFLICT(org_id,id) DO UPDATE SET data_json=excluded.data_json,updated_at=excluded.updated_at", params![d.org_id, r.id, sb, r.entity_key, r.data_jcs, r.updated_at_ms]).map_err(sql_err)?;
        let sql = format!(
            "INSERT INTO \"{}\"(org_id,id,is_sandbox,entity_key,amount_minor,currency_code,data_json,updated_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(org_id,id) DO UPDATE SET amount_minor=excluded.amount_minor,currency_code=excluded.currency_code,data_json=excluded.data_json,updated_at_ms=excluded.updated_at_ms",
            d.physical_table_name
        );
        self.conn
            .execute(
                &sql,
                params![
                    d.org_id,
                    r.id,
                    sb,
                    r.entity_key,
                    r.amount_minor,
                    r.currency,
                    r.data_jcs,
                    r.updated_at_ms
                ],
            )
            .map_err(sql_err)?;
        Ok(())
    }

    fn fetch_cst_batch(
        &self,
        d: &PromotionDescriptor,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<PromotedRowPayload>, ProblemDetails> {
        let cap = i64::try_from(limit.min(BACKFILL_MAX_BATCH_ROWS)).map_err(sql_err)?;
        let mut st = self.conn.prepare("SELECT id,entity_key,data_json,updated_at FROM cst_record WHERE org_id=?1 AND is_sandbox=?2 AND entity_key=?3 AND (?4 IS NULL OR id>?4) ORDER BY id ASC LIMIT ?5").map_err(sql_err)?;
        let rows = st
            .query_map(
                params![
                    d.org_id,
                    i64::from(d.is_sandbox),
                    d.entity_key,
                    after_id,
                    cap
                ],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                    ))
                },
            )
            .map_err(sql_err)?;
        rows.map(|item| {
            let (id, entity_key, raw, updated_at_ms) = item.map_err(sql_err)?;
            let (amount_minor, currency, data_jcs) = extract_money(&raw)?;
            Ok(PromotedRowPayload {
                id,
                entity_key,
                amount_minor,
                currency,
                data_jcs,
                updated_at_ms,
            })
        })
        .collect()
    }

    fn backfill_insert_do_nothing(
        &mut self,
        d: &PromotionDescriptor,
        rows: &[PromotedRowPayload],
    ) -> Result<usize, ProblemDetails> {
        validate_plg_table_name(&d.physical_table_name).map_err(sql_err)?;
        if rows.len() > BACKFILL_MAX_BATCH_ROWS {
            return Err(sql_err("batch > BACKFILL_MAX_BATCH_ROWS"));
        }
        let sql = format!(
            "INSERT INTO \"{}\"(org_id,id,is_sandbox,entity_key,amount_minor,currency_code,data_json,updated_at_ms) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(org_id,id) DO NOTHING",
            d.physical_table_name
        );
        let mut st = self.conn.prepare(&sql).map_err(sql_err)?;
        let sb = i64::from(d.is_sandbox);
        let mut n = 0;
        for r in rows {
            n += st
                .execute(params![
                    d.org_id,
                    r.id,
                    sb,
                    r.entity_key,
                    r.amount_minor,
                    r.currency,
                    r.data_jcs,
                    r.updated_at_ms
                ])
                .map_err(sql_err)?;
        }
        Ok(n)
    }

    fn acquire_entity_xact_lock(&mut self, _: &str, _: &str, _: i64) -> Result<(), ProblemDetails> {
        (!self.conn.is_autocommit()).then_some(()).ok_or_else(|| {
            promote_problem(
                409,
                "aifina.promote.tx_required",
                "immediate tx required",
                "Begin IMMEDIATE tx.",
            )
        })
    }

    fn compute_snapshots(
        &self,
        d: &PromotionDescriptor,
    ) -> Result<(CutoverSnapshot, CutoverSnapshot), ProblemDetails> {
        validate_plg_table_name(&d.physical_table_name).map_err(sql_err)?;
        let sb = i64::from(d.is_sandbox);
        let (mut cst, mut plg) = (CutoverSnapshot::default(), CutoverSnapshot::default());
        let mut s1 = self.conn.prepare("SELECT id,data_json FROM cst_record WHERE org_id=?1 AND is_sandbox=?2 AND entity_key=?3").map_err(sql_err)?;
        for item in s1
            .query_map(params![d.org_id, sb, d.entity_key], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(sql_err)?
        {
            let (id, raw) = item.map_err(sql_err)?;
            let (amt, _, jcs) = extract_money(&raw)?;
            cst.row_count += 1;
            cst.total_amount_minor += i128::from(amt);
            xor_accumulate_row(&mut cst.xor_sha256, &id, jcs.as_bytes());
        }
        let mut s2 = self
            .conn
            .prepare(&format!(
                "SELECT id,amount_minor,data_json FROM \"{}\" WHERE org_id=?1 AND is_sandbox=?2",
                d.physical_table_name
            ))
            .map_err(sql_err)?;
        for item in s2
            .query_map(params![d.org_id, sb], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .map_err(sql_err)?
        {
            let (id, amt, raw) = item.map_err(sql_err)?;
            let (_, _, jcs) = extract_money(&raw)?;
            plg.row_count += 1;
            plg.total_amount_minor += i128::from(amt);
            xor_accumulate_row(&mut plg.xor_sha256, &id, jcs.as_bytes());
        }
        Ok((cst, plg))
    }

    fn commit_cutover(
        &mut self,
        d: &PromotionDescriptor,
        cst: &CutoverSnapshot,
        plg: &CutoverSnapshot,
        cutover_at_ms: i64,
    ) -> Result<(), ProblemDetails> {
        self.conn.execute("UPDATE studio_promote_run SET state='PHASE3_CUTOVER_COMPLETE',read_from='plg',xor_sha256_cst=?4,xor_sha256_plg=?5,pre_cutover_xor_sha256=?4,post_cutover_xor_sha256=?5,cutover_at_ms=?6 WHERE org_id=?1 AND is_sandbox=?2 AND id=?3", params![d.org_id, i64::from(d.is_sandbox), d.run_id, cst.xor_sha256.as_slice(), plg.xor_sha256.as_slice(), cutover_at_ms]).map_err(sql_err)?;
        self.conn.execute("UPDATE ext_physical_name_map SET storage_tier='plugin_physical' WHERE org_id=?1 AND module_key=?2 AND ir_uid=?3", params![d.org_id, d.module_key, d.ir_uid]).map_err(sql_err)?;
        Ok(())
    }

    fn rollback_to_zero_ddl(
        &mut self,
        d: &PromotionDescriptor,
        _: &str,
    ) -> Result<(), ProblemDetails> {
        self.conn.execute("UPDATE studio_promote_run SET state='ROLLED_BACK',read_from='cst' WHERE org_id=?1 AND is_sandbox=?2 AND id=?3", params![d.org_id, i64::from(d.is_sandbox), d.run_id]).map_err(sql_err)?;
        self.conn.execute("UPDATE ext_physical_name_map SET storage_tier='zero_ddl_cst' WHERE org_id=?1 AND module_key=?2 AND ir_uid=?3", params![d.org_id, d.module_key, d.ir_uid]).map_err(sql_err)?;
        Ok(())
    }
}

/// Executes a [`CustomReport`] transparently over `cst_record` or `plg_<short>_<uid8>` + `cst_lines`.
pub fn execute_custom_report(
    conn: &Connection,
    org_id: &str,
    is_sandbox: bool,
    report: &mut CustomReport,
) -> Result<(), ProblemDetails> {
    let sb = i64::from(is_sandbox);
    let rows: Vec<String> = match report.storage_route() {
        ReportStorageRoute::ZeroDdlCst { entity_key } => conn.prepare("SELECT data_json FROM cst_record WHERE org_id=?1 AND is_sandbox=?2 AND entity_key=?3").map_err(sql_err)?.query_map(params![org_id, sb, entity_key], |r| r.get(0)).map_err(sql_err)?.collect::<Result<_, _>>().map_err(sql_err)?,
        ReportStorageRoute::PluginPhysical { table_name, .. } => {
            validate_plg_table_name(table_name).map_err(sql_err)?;
            conn.prepare(&format!("SELECT data_json FROM \"{table_name}\" WHERE org_id=?1 AND is_sandbox=?2")).map_err(sql_err)?.query_map(params![org_id, sb], |r| r.get(0)).map_err(sql_err)?.collect::<Result<_, _>>().map_err(sql_err)?
        }
    };
    for data in rows {
        report.accumulate("", &data)?;
    }
    for item in conn
        .prepare("SELECT collection_key,data_json FROM cst_lines WHERE org_id=?1 AND is_sandbox=?2")
        .map_err(sql_err)?
        .query_map(params![org_id, sb], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(sql_err)?
    {
        let (branch, data) = item.map_err(sql_err)?;
        report.accumulate(&branch, &data)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
