//! Real file-backed SQLite tests for `forecast::generate` / `inputs.sql` reconciliation (Z125/GAP_DETECTED).
use super::{generate, read};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use aifina_core::{
    AccountId, ActorId, CommandReceiptId, OrgId, PartyId, PaymentId, PrefixedUlid, SessionId,
    TenantCtx,
};
use rusqlite::{Connection, OpenFlags, TransactionBehavior, params};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;
use aifina_treasury::adapters::sql::forecast::read_day_composition;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const TENANT: &str = "ten_01J00000000000000000000001";
const AS_OF: &str = "2026-12-21";
const DUE: &str = "2026-12-28";
const ACC20: &str = "40702810200000000001";
const PAYEE_ACC20: &str = "40702810200000000002";

fn open_wal(path: &Path) -> Result<Connection, Err> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE,
    )?;
    conn.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;",
    )?;
    Ok(conn)
}

fn owner_ctx(org: &OrgId, scope: &str, actor_n: u64) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": TENANT,
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, actor_n),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": "owner",
        "policyEpoch": 1,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": scope,
        "readSensitive": true
    }))?)
}

fn forecast_query() -> String {
    json!({"asOfDay": AS_OF, "horizonDays": 30, "currency": "RUB"}).to_string()
}

fn seed_request(
    tx: &rusqlite::Transaction<'_>,
    org: &OrgId,
    req_id: &PaymentId,
    lim_id: &PrefixedUlid,
    acc_id: &PrefixedUlid,
    payee_id: &PartyId,
    amount_minor: i64,
    paid_minor: i64,
    state: &str,
    hold: i64,
    settled_jcs: &str,
) -> TestResult {
    tx.execute(
        "INSERT INTO trs_bdds_limit(org_id,id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',?3,?4,?5,'BLOCKING_ESCALATE')",
        params![
            org.as_str(),
            lim_id.as_str(),
            amount_minor,
            amount_minor - paid_minor,
            paid_minor
        ],
    )?;
    tx.execute(
        "INSERT INTO trs_payment_request(
            org_id,id,limit_id,payer_account_id,payee_id,initiator_principal_id,
            payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,
            amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold
         ) VALUES(?1,?2,?3,?4,?5,?6,?7,'RUB',?8,5,1,?9,?10,?11,?12,?13)",
        params![
            org.as_str(),
            req_id.as_str(),
            lim_id.as_str(),
            acc_id.as_str(),
            payee_id.as_str(),
            ActorId::from_parts(1, 0, 1).as_str(),
            PAYEE_ACC20,
            DUE,
            amount_minor,
            settled_jcs,
            paid_minor,
            state,
            hold
        ],
    )?;
    Ok(())
}

#[tokio::test]
async fn sqlite_forecast_inputs_sql_reconciles_r_u_hold_and_rejects_gap_detected() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("forecast.sqlite");
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let jur_id = PrefixedUlid::from_parts("jur", 1, 0, 1)?;
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc_id = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
    let imp_id = PrefixedUlid::from_parts("imp", 1, 0, 1)?;
    let bal_id = PrefixedUlid::from_parts("bal", 1, 0, 1)?;
    let inf_id = PrefixedUlid::from_parts("inf", 1, 0, 1)?;
    let gl_id = AccountId::generate();
    let payee_id = PartyId::from_parts(1, 0, 1);
    let rent_req = PaymentId::from_parts(1, 0, 1);
    let sup_req = PaymentId::from_parts(1, 0, 2);
    let hold_req = PaymentId::from_parts(1, 0, 3);
    let row_r = PrefixedUlid::from_parts("txn", 1, 0, 1)?;
    let row_u = PrefixedUlid::from_parts("txn", 1, 0, 2)?;

    {
        let mut conn = open_wal(&db_path)?;
        let tx = conn.transaction()?;
        for spec in aifina_schema_gen::baseline_table_specs() {
            tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
                &spec,
            )?)?;
        }
        tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
        let settings = json!({"bankLedgerAccounts": {acc_id.as_str(): gl_id.as_str()}}).to_string();
        for org in [&org_a, &org_b] {
            tx.execute(
                "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE',?3)",
                params![org.as_str(), TENANT, settings],
            )?;
        }
        tx.execute(
            "INSERT INTO ref_jurisdiction(id,created_at,valid_from,recorded_at,kind,code,path,name_i18n) VALUES(?1,1,'2026-01-01',1,'COUNTRY','RU','/RU','{}')",
            params![jur_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
            params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'51','active','RUB','2026-01-01')",
            params![gl_id.as_str(), org_a.as_str()],
        )?;
        tx.execute(
            "INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'LEGAL_ENTITY','Landlord LLC','landlord llc','{}',1,0,'/')",
            params![org_a.as_str(), payee_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,'tochka',4000000000000,'sec_01J00000000000000000000001')",
            params![org_a.as_str(), cid.as_str()],
        )?;
        tx.execute(
            "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
            params![org_a.as_str(), acc_id.as_str(), cid.as_str(), ACC20],
        )?;
        tx.execute(
            "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,?5,?5)",
            params![org_a.as_str(), imp_id.as_str(), acc_id.as_str(), "a".repeat(64), AS_OF],
        )?;
        tx.execute(
            "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) VALUES(?1,?2,?3,?4,'RUB',42000000,0,14000000,28000000,28000000,0,0,'RECONCILED')",
            params![org_a.as_str(), bal_id.as_str(), acc_id.as_str(), AS_OF],
        )?;
        let zero = json!({"minor": "0", "currency": "RUB"});
        tx.execute(
            "INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json) VALUES(?1,?2,?3,'2026-01-01',1,?4)",
            params![
                org_a.as_str(),
                inf_id.as_str(),
                acc_id.as_str(),
                json!({"art76Frozen": zero, "irreducibleMin": zero, "fullDebitStop": false}).to_string()
            ],
        )?;
        // Seed statement debits R (7M linked to rent) and U (7M separate service, unlinked).
        for (tx_id, ext, slot, purpose) in [
            (&row_r, "ref-r", "slot-r", "Rent December 2026"),
            (&row_u, "ref-u", "slot-u", "One-off consulting service"),
        ] {
            let fp = aifina_core::jcs_sha256_hex(&(ext, 7_000_000_i64, purpose))?;
            tx.execute(
                "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose) VALUES(?1,?2,?3,?4,?5,7000000,'RUB',0,?6,0,?7,0,?8,'POSTED_SETTLED','Landlord LLC','7727406020',?9)",
                params![org_a.as_str(), tx_id.as_str(), acc_id.as_str(), imp_id.as_str(), AS_OF, ext, fp, slot, purpose],
            )?;
        }
        // Rent 18M with R=7M already paid (11M remaining), Supplier 36M approved, Hold 5M quarantined.
        let r_settled =
            json!({row_r.as_str(): {"minor": "7000000", "currency": "RUB"}}).to_string();
        seed_request(
            &tx,
            &org_a,
            &rent_req,
            &PrefixedUlid::from_parts("lim", 1, 0, 1)?,
            &acc_id,
            &payee_id,
            18_000_000,
            7_000_000,
            "PARTIALLY_PAID",
            0,
            &r_settled,
        )?;
        seed_request(
            &tx,
            &org_a,
            &sup_req,
            &PrefixedUlid::from_parts("lim", 1, 0, 2)?,
            &acc_id,
            &payee_id,
            36_000_000,
            0,
            "APPROVED_IN_CALENDAR",
            0,
            "{}",
        )?;
        seed_request(
            &tx,
            &org_a,
            &hold_req,
            &PrefixedUlid::from_parts("lim", 1, 0, 3)?,
            &acc_id,
            &payee_id,
            5_000_000,
            0,
            "BEC_HOLD",
            1,
            "{}",
        )?;
        tx.commit()?;
    }

    let ctx_a = owner_ctx(&org_a, "*", 1)?;
    let ctx_b = owner_ctx(&org_b, "*", 2)?;
    let ctx_restricted = owner_ctx(&org_a, "dir_other", 3)?;
    let q_raw = forecast_query();

    // Generate snapshot via real SQL inputs.sql on org_a.
    let snap_1_id = {
        let mut conn = open_wal(&db_path)?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = generate(&mut SqlTx(&tx), &ctx_a, &q_raw).await?;
        tx.commit()?;
        let v: Value = serde_json::from_str(&raw)?;
        v["aggregateId"]
            .as_str()
            .ok_or("missing aggregateId")?
            .to_owned()
    };

    // Read full forecast and pinned day composition; confirm R/U/hold exclusion and -19M min.
    {
        let mut conn = open_wal(&db_path)?;
        let tx = conn.transaction()?;
        let fc: Value = serde_json::from_str(&read(&mut SqlTx(&tx), &ctx_a, &q_raw).await?)?;
        assert_eq!(fc["id"], snap_1_id);
        assert_eq!(
            fc["freeCashB0"],
            json!({"minor": "28000000", "currency": "RUB"})
        );
        assert_eq!(fc["dailySeries"].as_array().map(Vec::len), Some(30));
        assert_eq!(
            fc["minBalance"]["p50"],
            json!({"minor": "-19000000", "currency": "RUB"})
        );
        assert_eq!(fc["firstGapDays"][1], DUE);

        let comp: Value = serde_json::from_str(
            &read_day_composition(
                &mut SqlTx(&tx),
                &ctx_a,
                &json!({
                    "asOfDay": AS_OF,
                    "horizonDays": 30,
                    "currency": "RUB",
                    "day": DUE,
                    "snapshotId": snap_1_id
                })
                .to_string(),
            )
            .await?,
        )?;
        assert_eq!(comp["snapshotId"], snap_1_id);
        assert_eq!(comp["dayClose"]["p50"]["minor"], "-19000000");
        assert_eq!(comp["dayNetFlow"]["minor"], "-47000000");
        let items = comp["items"].as_array().ok_or("missing items")?;
        assert_eq!(
            items.len(),
            2,
            "only rent remaining and supplier must appear: {items:?}"
        );
        let ids: Vec<&str> = items
            .iter()
            .filter_map(|i| i["sourceId"].as_str())
            .collect();
        assert!(ids.contains(&rent_req.as_str()));
        assert!(ids.contains(&sup_req.as_str()));
        assert!(!ids.contains(&hold_req.as_str()));
        assert!(!ids.contains(&row_u.as_str()));
        let rent_item = items
            .iter()
            .find(|i| i["sourceId"] == rent_req.as_str())
            .ok_or("missing rent")?;
        assert_eq!(rent_item["contribution"]["p50"]["minor"], "-11000000");
        let sup_item = items
            .iter()
            .find(|i| i["sourceId"] == sup_req.as_str())
            .ok_or("missing supplier")?;
        assert_eq!(sup_item["contribution"]["p50"]["minor"], "-36000000");

        // Access & missing snapshot guards.
        let err_scope = read_day_composition(
            &mut SqlTx(&tx),
            &ctx_restricted,
            &json!({"asOfDay": AS_OF, "horizonDays": 30, "currency": "RUB", "day": DUE, "snapshotId": snap_1_id}).to_string(),
        )
        .await
        .expect_err("restricted scope must fail 403");
        assert_eq!(err_scope.status, 403);
        let err_missing = read_day_composition(
            &mut SqlTx(&tx),
            &ctx_a,
            &json!({"asOfDay": AS_OF, "horizonDays": 30, "currency": "RUB", "day": DUE, "snapshotId": "pay_01J00000000000000000000999"}).to_string(),
        )
        .await
        .expect_err("missing pinned snapshot must fail 404");
        assert_eq!(err_missing.status, 404);
        let err_org = read(&mut SqlTx(&tx), &ctx_b, &q_raw)
            .await
            .expect_err("foreign org must not read org_a snapshot");
        assert_eq!(err_org.status, 404);
    }

    // Reopen WAL DB, measure recovery time in seconds, replay generate -> identical -19M series.
    let t0 = Instant::now();
    let mut conn = open_wal(&db_path)?;
    let snap_2_id = {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let raw = generate(&mut SqlTx(&tx), &ctx_a, &q_raw).await?;
        tx.commit()?;
        let v: Value = serde_json::from_str(&raw)?;
        v["aggregateId"]
            .as_str()
            .ok_or("missing replay aggregateId")?
            .to_owned()
    };
    let recovery_secs = t0.elapsed().as_secs_f64();
    eprintln!("B32 SQLite forecast recovery_secs={recovery_secs:.6}");
    {
        let tx = conn.transaction()?;
        let fc2: Value = serde_json::from_str(&read(&mut SqlTx(&tx), &ctx_a, &q_raw).await?)?;
        assert_eq!(fc2["id"], snap_2_id);
        assert_eq!(fc2["freeCashB0"]["minor"], "28000000");
        assert_eq!(fc2["minBalance"]["p50"]["minor"], "-19000000");
        assert_eq!(fc2["firstGapDays"][1], DUE);
    }

    // GAP_DETECTED refusal via real SQL inputs.sql: zero new snapshots persisted.
    let count_before: i64 =
        conn.query_row("SELECT count(*) FROM trs_cash_forecast_snap", [], |r| {
            r.get(0)
        })?;
    conn.execute(
        "UPDATE bnk_daily_balance SET status='GAP_DETECTED', variance_minor=-1 WHERE org_id=?1 AND id=?2",
        params![org_a.as_str(), bal_id.as_str()],
    )?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err_gap = generate(&mut SqlTx(&tx), &ctx_a, &q_raw)
            .await
            .expect_err("GAP_DETECTED must block confident forecast");
        assert!(
            matches!(err_gap.status, 409 | 422),
            "unexpected status: {err_gap:?}"
        );
        assert!(
            err_gap.detail.contains("UNRECONCILED")
                || err_gap.code.contains("unreconciled")
                || err_gap.code.contains("incomplete"),
            "unexpected gap error: {err_gap:?}"
        );
    }
    let count_after: i64 =
        conn.query_row("SELECT count(*) FROM trs_cash_forecast_snap", [], |r| {
            r.get(0)
        })?;
    assert_eq!(
        count_before, count_after,
        "GAP_DETECTED must not write a new snapshot"
    );
    Ok(())
}
