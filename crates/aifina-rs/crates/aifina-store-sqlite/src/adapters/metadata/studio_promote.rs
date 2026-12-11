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
mod tests {
    use super::*;
    use crate::adapters::metadata::apply_metadata_migration;
    use aifina_core::canonicalize_jcs_bytes;
    use aifina_studio::{
        application::{bundle_service::AxiomaIrBundle, custom_report_compiler::CustomReport},
        promote::{
            DualWriteStorageRouter, PluginPhysicalPackageEmitter, PromoteStartRequest,
            PromoteToModuleService,
        },
    };
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{Value, json};
    use std::{collections::BTreeMap, time::Instant};

    const IR_SCHEMA: &str =
        include_str!("../../../../../../../plan/examples/schemas/axioma-ir-v2.schema.json");
    fn uid(p: &str, s: &str) -> String {
        format!("{p}_01J9Z8Y7X6W5V4T3S2R1Q0P9{s}")
    }

    #[test]
    fn sqlite_3phase_promote_ulid_parity_and_rollback() -> Result<(), Box<dyn std::error::Error>> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch("PRAGMA foreign_keys = ON; BEGIN IMMEDIATE;")?;
        apply_metadata_migration(&conn)?;
        let (org, ten, id1, id2, id3, id4) = (
            uid("org", "A1"),
            uid("ten", "A0"),
            uid("cst", "N1"),
            uid("cst", "N2"),
            uid("cst", "N3"),
            uid("cst", "N4"),
        );
        conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Fleet','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')", params![org, ten])?;
        for (id, amt) in [(&id1, 100), (&id2, 200), (&id3, 300)] {
            conn.execute("INSERT INTO cst_record(org_id,id,is_sandbox,entity_key,data_json,created_at,updated_at) VALUES(?1,?2,0,'acme.fleet.waybill',?3,10,10)", params![org, id, format!(r#"{{"fuel_cost_minor":{{"currency":"USD","minor":"{amt}"}}}}"#)])?;
        }
        conn.execute("INSERT INTO cst_lines(org_id,is_sandbox,id,record_id,collection_key,line_no,data_json) VALUES(?1,0,?2,?3,'routes',1,'{\"distance_km_scaled11\":\"100000000000\"}')", params![org, uid("cst", "L1"), id1])?;
        conn.execute("INSERT INTO cst_ref_edges(org_id,is_sandbox,source_id,field_key,target_entity,target_id) VALUES(?1,0,?2,'vehicle','acme.fleet.vehicle',?3)", params![org, id1, id2])?;
        conn.execute("INSERT INTO cst_module_link(org_id,id,is_sandbox,source_entity,source_id,link_name,target_entity,target_id,ext_json,created_at) VALUES(?1,?2,0,'acme.fleet.waybill',?3,'vehicle_link','acme.fleet.vehicle',?4,'{}',10)", params![org, uid("cst", "M1"), id1, id2])?;
        let (a1, a2, av1, av2, je) = (
            uid("acc", "01"),
            uid("acc", "02"),
            uid("acc", "11"),
            uid("acc", "12"),
            uid("jrn", "21"),
        );
        for (a, av, code) in [(&a1, &av1, "10"), (&a2, &av2, "60")] {
            conn.execute("INSERT INTO fin_account(org_id,id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,?3,'active','USD','2026-01-01')", params![org, a, code])?;
            conn.execute("INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES(?1,?2,1,?3,?4,'balance','active',1,'{}','','2026-01-01',1)", params![org, av, a, code])?;
        }
        conn.execute("INSERT INTO fin_journal_entry(org_id,id,created_at,seal_entry_id,document_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency) VALUES(?1,?2,1,?2,?3,'BU','2026-01-10','2026-01',10,'waybill','regular',0,'usr_1','USD')", params![org, je, id1])?;
        for (jl, ln, side, av) in [
            (uid("jrn", "31"), 1, "debit", &av1),
            (uid("jrn", "32"), 2, "credit", &av2),
        ] {
            conn.execute("INSERT INTO fin_journal_line(org_id,id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry) VALUES(?1,?2,1,?3,'BU',?4,?5,?6,100,'USD',100,0,0,0)", params![org, jl, je, ln, side, av])?;
        }
        conn.execute("INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,10,'usr_1')", params![org, je])?;

        let mut v = serde_json::from_str::<Value>(IR_SCHEMA)?["examples"][0].clone();
        v["pages"][0]["visibleRules"] = json!({"available":"doc.fuel_cost_minor > 0"});
        let key = SigningKey::from_bytes(&[31; 32]);
        let digest = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&v)?)?.ast_digest()?;
        let att = &mut v["publishGates"]["attestation"];
        att["bundleAstSha256"] = digest.into();
        att.as_object_mut().ok_or("att")?.remove("signatureEd25519");
        att["signatureEd25519"] = STANDARD
            .encode(key.sign(&canonicalize_jcs_bytes(att)?).to_bytes())
            .into();
        let bundle = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&v)?)?;
        let pkg = PluginPhysicalPackageEmitter.emit(
            &bundle,
            &BTreeMap::from([("axioma_ir_gate_v2".into(), key.verifying_key())]),
            1,
        )?;
        let doc_t = pkg
            .entities
            .iter()
            .find(|e| e.entity_kind == "document")
            .ok_or("doc")?;

        let svc = PromoteToModuleService::new(2)?;
        let mut store = SqliteStudioPromoteStore::new(&conn);
        let mut d1 = svc.start_phase1_expand(
            &mut store,
            PromoteStartRequest {
                run_id: uid("cst", "R1"),
                org_id: org.clone(),
                is_sandbox: false,
                module_key: "acme.fleet",
                promotion_epoch: 1,
                started_at_ms: 100,
            },
            doc_t,
        )?;
        for (id, amt, ts) in [(&id1, 150, 200), (&id4, 400, 201)] {
            DualWriteStorageRouter.write_record(
                &mut store,
                &d1,
                &PromotedRowPayload {
                    id: id.clone(),
                    entity_key: "acme.fleet.waybill".into(),
                    amount_minor: amt,
                    currency: "USD".into(),
                    data_jcs: format!(
                        r#"{{"fuel_cost_minor":{{"currency":"USD","minor":"{amt}"}}}}"#
                    ),
                    updated_at_ms: ts,
                },
            )?;
        }
        let bf = svc.run_phase2_backfill(&mut store, &mut d1, doc_t)?;
        let id1_amt: i64 = conn.query_row(
            &format!(
                "SELECT amount_minor FROM \"{}\" WHERE id=?1",
                doc_t.physical_table_name
            ),
            [&id1],
            |r| r.get(0),
        )?;
        assert_eq!((bf.rows_scanned, bf.rows_inserted, id1_amt), (4, 2, 150));

        let mut r_pre = CustomReport::compile(&bundle, "fleet_fuel_burn_report", true)?
            .with_storage_route(DualWriteStorageRouter::route_read(&d1));
        execute_custom_report(&conn, &org, false, &mut r_pre)?;
        let out = svc.execute_phase3_cutover(&mut store, &mut d1, doc_t, 300)?;
        let mut r_post = CustomReport::compile(&bundle, "fleet_fuel_burn_report", true)?
            .with_storage_route(out.route);
        execute_custom_report(&conn, &org, false, &mut r_post)?;
        assert_eq!(r_pre.result()?, r_post.result()?);
        let (jd, es, ls): (String, String, String) = (
            conn.query_row(
                "SELECT document_id FROM fin_journal_entry WHERE id=?1",
                [&je],
                |r| r.get(0),
            )?,
            conn.query_row(
                "SELECT source_id FROM cst_ref_edges WHERE org_id=?1",
                [&org],
                |r| r.get(0),
            )?,
            conn.query_row(
                "SELECT source_id FROM cst_module_link WHERE org_id=?1",
                [&org],
                |r| r.get(0),
            )?,
        );
        assert_eq!((jd, es, ls), (id1.clone(), id1.clone(), id1));

        conn.execute(
            &format!(
                "UPDATE \"{}\" SET amount_minor=amount_minor+1 WHERE id=?1",
                doc_t.physical_table_name
            ),
            [&id2],
        )?;
        let mut d2 = svc.start_phase1_expand(
            &mut store,
            PromoteStartRequest {
                run_id: uid("cst", "R2"),
                org_id: org.clone(),
                is_sandbox: false,
                module_key: "acme.fleet",
                promotion_epoch: 2,
                started_at_ms: 400,
            },
            doc_t,
        )?;
        let t0 = Instant::now();
        let err = svc
            .execute_phase3_cutover(&mut store, &mut d2, doc_t, 450)
            .err()
            .ok_or("drift")?;
        assert!(t0.elapsed().as_millis() < 10 && err.code == "aifina.promote.amount_sum_mismatch");
        let (st, rf): (String, String) = conn.query_row(
            "SELECT state,read_from FROM studio_promote_run WHERE id=?1",
            [&d2.run_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let tier: String = conn.query_row(
            "SELECT storage_tier FROM ext_physical_name_map WHERE org_id=?1 AND ir_uid=?2",
            params![org, doc_t.ir_uid],
            |r| r.get(0),
        )?;
        let cnt: i64 = conn.query_row(
            "SELECT COUNT(*) FROM cst_record WHERE org_id=?1",
            [&org],
            |r| r.get(0),
        )?;
        assert_eq!(
            (st.as_str(), rf.as_str(), tier.as_str(), cnt),
            ("ROLLED_BACK", "cst", "zero_ddl_cst", 4)
        );
        conn.execute_batch("COMMIT;")?;
        Ok(())
    }
}
