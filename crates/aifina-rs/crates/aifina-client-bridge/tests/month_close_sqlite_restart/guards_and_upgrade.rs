//! SQLite3MC DB guards (incomplete RUNNING run, offsetting PBU 18 categories, WORM),
//! redacted HR PII verification, restricted direction payroll summary isolation,
//! late rollback snapshot comparison, and real P3.6 predecessor upgrade.

use std::collections::BTreeMap;

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, SessionId, TenantCtx, TenantId,
};
use aifina_ports::{BoxFuture, EgressPort, EgressRequest, EgressResponse};
use aifina_store_sqlite::{
    apply_journal_migration, apply_month_close_migration, apply_settlement_migration,
    rusqlite::{Connection, params},
    standalone_db_opener::{DeviceProfile, SyncProfile, open_hardened_connection},
};
use aifina_testkit::month_close_scenario::{
    RAW_HIRE_PII_TOKENS, predecessor_p36_schema, seed_p36_journal_and_fx_history_sql,
};
use serde_json::json;
use zeroize::Zeroizing;

/// Controlled mock `EgressPort` for FNS NPD receipt confirmation and SFR EFS-1 delivery.
pub(super) struct MockEgressPort {
    pub(super) npd_inn: String,
    pub(super) npd_issued_on: String,
    pub(super) npd_amount_minor: i64,
}

impl EgressPort for MockEgressPort {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, aifina_core::ProblemDetails>> {
        let body = if req.connector_key == "fns_npd" {
            let uuid = req.target_uri.rsplit('/').next().unwrap_or("npd-1");
            json!({
                "receiptUuid": uuid,
                "payeeInn": self.npd_inn,
                "issuedOn": self.npd_issued_on,
                "amount": {"currency": "RUB", "minor": self.npd_amount_minor.to_string()},
                "status": "VALID"
            })
        } else {
            json!({"delivered": true, "deliveryReceiptId": "SFR-SQLITE-DEL-001"})
        };
        let bytes = serde_json::to_vec(&body).unwrap_or_default();
        Box::pin(async move {
            Ok(EgressResponse {
                status_code: 200,
                headers: BTreeMap::new(),
                body_bytes: bytes,
            })
        })
    }
}

/// Snapshot of durable SQLite state for exact rollback comparison across late failures.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct SqliteRollbackSnap {
    pub(super) period_state: (String, i64),
    pub(super) runs: Vec<(String, String)>,
    pub(super) entries: i64,
    pub(super) seals: i64,
    pub(super) vat_snaps: i64,
    pub(super) dt_items: i64,
    pub(super) dt_bals: i64,
    pub(super) outbox: i64,
    pub(super) receipts: i64,
}

pub(super) fn capture_rollback_snap(
    conn: &Connection,
    org: &str,
    period: &str,
) -> Result<SqliteRollbackSnap, String> {
    let period_state: (String, i64) = conn
        .query_row(
            "SELECT lock_status, lock_epoch FROM fin_period_lock WHERE org_id=?1 AND book_code='RSBU' AND period_id=?2",
            params![org, period],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    let mut stmt = conn
        .prepare("SELECT id, status FROM fin_month_close_run WHERE org_id=?1 AND posting_period=?2 ORDER BY started_at, id")
        .map_err(|e| e.to_string())?;
    let runs: Vec<(String, String)> = stmt
        .query_map(params![org, period], |r| Ok((r.get(0)?, r.get(1)?)))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    let cnt = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, params![org], |r| r.get(0))
            .map_err(|e| e.to_string())
    };
    Ok(SqliteRollbackSnap {
        period_state,
        runs,
        entries: cnt("SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1")?,
        seals: cnt("SELECT COUNT(*) FROM fin_entry_seal WHERE org_id=?1")?,
        vat_snaps: cnt("SELECT COUNT(*) FROM tax_vat_170_proportion_snap WHERE org_id=?1")?,
        dt_items: cnt("SELECT COUNT(*) FROM tax_deferred_item_snap WHERE org_id=?1")?,
        dt_bals: cnt("SELECT COUNT(*) FROM tax_deferred_balance_snap WHERE org_id=?1")?,
        outbox: cnt("SELECT COUNT(*) FROM sync_outbox WHERE org_id=?1")?,
        receipts: cnt("SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id=?1")?,
    })
}

/// Verifies zero raw HR PII outside `hr_pii_vault` after reopening SQLite3MC.
pub(super) fn assert_zero_raw_pii_outside_vault(
    conn: &Connection,
    org: &str,
) -> Result<(), String> {
    let queries = [
        (
            "local_cmd_receipt",
            "SELECT payload_jcs FROM local_cmd_receipt WHERE org_id=?1",
        ),
        (
            "sync_outbox",
            "SELECT payload FROM sync_outbox WHERE org_id=?1",
        ),
        (
            "fin_journal_entry",
            "SELECT COALESCE(description,'') FROM fin_journal_entry WHERE org_id=?1",
        ),
        (
            "hr_person",
            "SELECT snils_blind_idx || '|' || COALESCE(inn_blind_idx,'') || '|' || children_deduction_spec_jcs FROM hr_person WHERE org_id=?1",
        ),
        (
            "hr_efs1_outbox",
            "SELECT signed_event_id || '|' || COALESCE(xml_vaulter_ref,'') FROM hr_efs1_outbox WHERE org_id=?1",
        ),
    ];
    for (tbl, sql) in queries {
        let mut st = conn.prepare(sql).map_err(|e| e.to_string())?;
        let rows: Vec<String> = st
            .query_map(params![org], |r| r.get(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        for txt in rows {
            for tok in RAW_HIRE_PII_TOKENS {
                assert!(
                    !txt.contains(tok),
                    "raw HR PII token `{tok}` leaked into {tbl}: {txt}"
                );
            }
        }
    }
    Ok(())
}

/// Verifies DB guards reject: forged SUCCEEDED insert, valid RUNNING row with missing stages/effects,
/// offsetting PBU 18 category errors, WORM deletes, and closed register deletes.
pub(super) fn assert_sqlite_guards_and_fk(
    conn: &Connection,
    org: &str,
    expected_lic_epoch: i64,
    period_lock_epoch_before: i64,
) -> Result<(), String> {
    // 1. PRAGMA foreign_key_check & composite FK list.
    let mut fk_chk = conn
        .prepare("PRAGMA foreign_key_check")
        .map_err(|e| e.to_string())?;
    let viols: Vec<String> = fk_chk
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    assert!(
        viols.is_empty(),
        "PRAGMA foreign_key_check violations: {viols:?}"
    );
    let mut fk_list = conn
        .prepare("PRAGMA foreign_key_list('pay_calc_register')")
        .map_err(|e| e.to_string())?;
    let targets: Vec<String> = fk_list
        .query_map([], |r| r.get::<_, String>(2))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;
    assert!(targets.iter().any(|t| t == "hr_employment"));

    // 2. License admission epoch is recorded from licensing (NOT period lock epoch!).
    let recorded_ep: i64 = conn
        .query_row(
            "SELECT license_admission_epoch FROM fin_month_close_run WHERE org_id=?1 AND posting_period='2026-03' AND status='SUCCEEDED'",
            params![org],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(recorded_ep, expected_lic_epoch);
    assert_ne!(recorded_ep, period_lock_epoch_before);

    // 3. Forged direct SUCCEEDED insert blocked.
    let forged = conn.execute(
        "INSERT INTO fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) \
         VALUES ('mcr_01J00000000000000000000099',?1,'RSBU','2026-05','aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa','SUCCEEDED',1)",
        params![org],
    );
    assert!(forged.is_err(), "forged SUCCEEDED insert must fail");

    // 4. Valid RUNNING row with missing stages/effects CANNOT finalize to SUCCEEDED!
    let inc_id = "mcr_01J00000000000000000000098";
    conn.execute(
        "INSERT INTO fin_month_close_run (id,org_id,book_code,posting_period,input_fingerprint,status,started_at) \
         VALUES (?1,?2,'RSBU','2026-05','bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb','RUNNING',10)",
        params![inc_id, org],
    )
    .map_err(|e| e.to_string())?;
    let bad_fin = conn.execute(
        "UPDATE fin_month_close_run SET status='SUCCEEDED', completed_at=20 WHERE org_id=?1 AND id=?2",
        params![org, inc_id],
    );
    assert!(
        bad_fin.is_err(),
        "incomplete RUNNING row with missing stages/effects must fail finalization"
    );

    // 5. Offsetting category errors (+100 / -100) in tax_deferred_balance_snap CANNOT finalize!
    let all_stages = r#"["STAGE0_PRECHECK","STAGE1A_ASSETS","STAGE1B_PREPAID_DEFERRED","STAGE1C_VACATION_RESERVE","STAGE1D_AVCO_TRUE_UP","STAGE2_FX_REVALUATION","STAGE3_DOUBTFUL_DEBT","STAGE4_NORMATIVE_EXPENSES","STAGE5_COST_POOLS","STAGE6_ADMIN_SELLING","STAGE7_FINANCIAL_RESULT","STAGE8_CURRENT_TAX","STAGE9_DEFERRED_TAX","STAGE10_FINALIZE"]"#;
    let pre_ok = r#"{"checksEvaluated":36,"findings":[],"passed":true,"postingPeriod":"2026-05"}"#;
    conn.execute(
        "INSERT OR REPLACE INTO fin_period_lock (org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES (?1,'RSBU','2026-05','SOFT_CLOSED',2,'usr_01J00000000000000000000001',10)",
        params![org],
    ).map_err(|e| e.to_string())?;
    conn.execute(
        "UPDATE fin_month_close_run SET precheck_36_report_jcs=?3, completed_stages_jcs=?4 WHERE org_id=?1 AND id=?2",
        params![org, inc_id, pre_ok, all_stages],
    ).map_err(|e| e.to_string())?;
    // Two items with 0 deferred tax, but balance snaps have offsetting +100 and -100 errors!
    conn.execute(
        "INSERT INTO tax_deferred_balance_snap (id,org_id,close_run_id,posting_period,pbu18_category,pbu18_origin,carrying_bu_minor,carrying_nu_minor,taxable_td_sum_minor,deductible_td_sum_minor,profit_tax_rate_num,profit_tax_rate_den,target_ona_09_minor,target_ono_77_minor,delta_ona_09_minor,delta_ono_77_minor,rate_change_remeasure_minor,created_at) \
         VALUES ('tdb_01J00000000000000000000091',?1,?2,'2026-05','CAT_A','pnl_99',0,0,0,0,25,100,0,100,0,0,0,10), \
                ('tdb_01J00000000000000000000092',?1,?2,'2026-05','CAT_B','pnl_99',0,0,0,0,25,100,100,0,0,0,0,10)",
        params![org, inc_id],
    ).map_err(|e| e.to_string())?;
    let offset_fin = conn.execute(
        "UPDATE fin_month_close_run SET status='SUCCEEDED', completed_at=20 WHERE org_id=?1 AND id=?2",
        params![org, inc_id],
    );
    assert!(
        offset_fin.is_err(),
        "offsetting per-category 09/77 errors must fail finalization"
    );

    // 6. WORM deletes, closed register deletes, audit_read, sensitive GL.
    assert!(
        conn.execute(
            "DELETE FROM tax_vat_170_proportion_snap WHERE org_id=?1",
            params![org]
        )
        .is_err()
    );
    assert!(
        conn.execute(
            "DELETE FROM pay_calc_register WHERE org_id=?1",
            params![org]
        )
        .is_err()
    );
    let aud_cnt: i64 = conn
        .query_row("SELECT COUNT(*) FROM authz_read_audit WHERE org_id=?1 AND resource_type='hr_pii_vault'", params![org], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    assert!(aud_cnt >= 1);
    let sens_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1 AND is_sensitive_entry=1",
            params![org],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert!(sens_cnt >= 1);
    Ok(())
}

/// Verifies restricted reader (`visible_direction_ids = dir_a`) receives ONLY `dir_a` when BOTH
/// `dir_a` and `dir_b` have independently publishable (`k = 3`, non-dominant) totals.
pub(super) fn assert_restricted_direction_payroll_summary(
    conn: &Connection,
    org: &OrgId,
    dir_a: &str,
    dir_b: &str,
) -> Result<(), String> {
    let suffix = &org.as_str()[4..];
    let restricted = TenantCtx {
        tenant_id: TenantId::parse(&format!("ten_{suffix}")).map_err(|e| e.to_string())?,
        org_id: org.clone(),
        actor_id: ActorId::parse(&format!("usr_{suffix}")).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse(&format!("ses_{suffix}")).map_err(|e| e.to_string())?,
        active_role_id: "cfo".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        visible_direction_ids: dir_a.to_owned(),
        read_sensitive: false,
        correlation_id: CommandReceiptId::generate(),
    };
    let page = aifina_store_sqlite::adapters::payroll::reads::query(
        conn,
        &restricted,
        "payroll.summary.read",
        &json!({"inPeriodMonth": "2026-04"}),
        1_775_000_000_000,
    )
    .map_err(|e| e.detail)?;
    let bkts = page.data["buckets"].as_array().ok_or("missing buckets")?;
    assert_eq!(
        bkts.len(),
        1,
        "restricted reader must see ONLY authorized direction bucket"
    );
    assert_eq!(bkts[0]["directionId"], json!(dir_a));
    assert_eq!(bkts[0]["rolledUp"], json!(false));
    assert_eq!(
        bkts[0]["totalGross"],
        json!({"currency": "RUB", "minor": "300000"})
    );
    assert!(!bkts.iter().any(|b| b["directionId"] == json!(dir_b)));
    Ok(())
}

/// Real P3.6 predecessor SQLite schema (including FX tables) with seeded journal + `fin_entry_seal`
/// + `fin_fx_revaluation` history upgraded cleanly by `apply_month_close_migration`.
pub(super) fn verify_p36_sqlite_upgrade() -> Result<(), String> {
    let tmp = tempfile::tempdir().map_err(|e| e.to_string())?;
    let db_path = tmp.path().join("upgrade.aifina");
    let dek = Zeroizing::new([0x42u8; 32]);
    let (mut conn, _lock) = open_hardened_connection(
        &db_path,
        &dek,
        false,
        SyncProfile::Normal,
        DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let base_ddl = predecessor_p36_schema(false)?;
    conn.execute_batch(&base_ddl).map_err(|e| e.to_string())?;
    {
        let tx = conn
            .transaction_with_behavior(
                aifina_store_sqlite::rusqlite::TransactionBehavior::Immediate,
            )
            .map_err(|e| e.to_string())?;
        aifina_store_sqlite::adapters::coa::apply_coa_dimensions_migration(&tx)
            .map_err(|e| e.to_string())?;
        tx.execute_batch(&seed_p36_journal_and_fx_history_sql(false))
            .map_err(|e| e.to_string())?;
        apply_journal_migration(&tx).map_err(|e| e.to_string())?;
        apply_settlement_migration(&tx).map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
    }

    let pre_mc: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='fin_month_close_run'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        pre_mc, 0,
        "P3.6 predecessor must not contain fin_month_close_run"
    );
    let pre_seal: (String, i64) = conn
        .query_row("SELECT entry_id, sealed_at FROM fin_entry_seal", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(|e| e.to_string())?;
    let pre_fx: (String, i64) = conn
        .query_row(
            "SELECT id, delta_bu_minor FROM fin_fx_revaluation",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(pre_fx.1, 20_000);

    apply_month_close_migration(&conn).map_err(|e| e.to_string())?;
    apply_month_close_migration(&conn).map_err(|e| e.to_string())?;

    let post_cnt: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name IN ('fin_month_close_run','tax_vat_170_proportion_snap','tax_deferred_item_snap','tax_deferred_balance_snap','hr_pii_vault','hr_person','hr_staffing_slot','hr_employment','hr_efs1_outbox','pay_calc_register')",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(post_cnt, 10);
    let post_seal: (String, i64) = conn
        .query_row("SELECT entry_id, sealed_at FROM fin_entry_seal", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .map_err(|e| e.to_string())?;
    let post_fx: (String, i64) = conn
        .query_row(
            "SELECT id, delta_bu_minor FROM fin_fx_revaluation",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        post_seal, pre_seal,
        "fin_entry_seal must survive P3.6->P3.7 upgrade intact"
    );
    assert_eq!(
        post_fx, pre_fx,
        "fin_fx_revaluation must survive P3.6->P3.7 upgrade intact"
    );

    let mut fk_chk = conn
        .prepare("PRAGMA foreign_key_check")
        .map_err(|e| e.to_string())?;
    assert_eq!(
        fk_chk
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .count(),
        0
    );
    let _ = PrefixedUlid::generate("chk");
    Ok(())
}
