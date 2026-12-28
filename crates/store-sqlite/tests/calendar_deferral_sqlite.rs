//! Real file-backed SQLite 3.54 STRICT tests for calendar deferral requests (`B45a`: Z139, Z140).
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails, SessionId,
    TenantCtx, TenantId, canonicalize_jcs_string,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;
use aifina_store_sqlite::{
    adapters::tax,
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_treasury::adapters::sql::treasury_requests::{
    DEFERRAL_GRANT_KEY_PREFIX, DEFERRAL_LOOKUP, DEFERRAL_REQUEST,
};
use zeroize::Zeroizing;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const NOW: i64 = 1_800_000_000_000;
const DIR_RENT: &str = "dir_01J00000000000000000000139";
const DIR_OTHER: &str = "dir_01J00000000000000000000140";
const ART_RENT: &str = "art_01J00000000000000000000139";
const CONN_1: &str = "bcn_01J00000000000000000000139";
const ACC_1: &str = "acc_01J00000000000000000000139";
const PTY_1: &str = "pty_01J00000000000000000000139";
const LIM_1: &str = "lim_01J00000000000000000000139";
const LIM_2: &str = "lim_01J00000000000000000000140";
const PAY_RENT: &str = "pay_01J00000000000000000000139";
const PAY_SECOND: &str = "pay_01J00000000000000000000140";
const SNAP_V1: &str = "snp_01J00000000000000000000139";
const SNAP_V2: &str = "snp_01J00000000000000000000140";

fn ctx_for(
    org_id: OrgId,
    tenant_id: TenantId,
    actor_id: ActorId,
    role: &str,
    visible_directions: &str,
    read_sensitive: bool,
    policy_epoch: u64,
) -> TenantCtx {
    TenantCtx {
        org_id,
        tenant_id,
        actor_id,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: role.into(),
        visible_direction_ids: visible_directions.into(),
        read_sensitive,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn open_host(db_path: &Path) -> Test<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        db_path,
        &Zeroizing::new([9; 32]),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn init_schema(db: &Connection) -> Test {
    for spec in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    Ok(())
}

fn seed_org(db: &Connection, org_id: &OrgId, tenant_id: &TenantId, name: &str) -> Test {
    db.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) \
         VALUES(?1,?2,1,?3,'RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![org_id.as_str(), tenant_id.as_str(), name],
    )?;
    Ok(())
}

fn seed_grant(
    db: &Connection,
    org_id: &OrgId,
    actor_id: &ActorId,
    can_request: bool,
    can_decide: bool,
    basis_accessible: bool,
    policy_epoch: u64,
) -> Test {
    let key = format!("{DEFERRAL_GRANT_KEY_PREFIX}{actor_id}");
    let val = canonicalize_jcs_string(&json!({
        "canRequest": can_request,
        "canDecide": can_decide,
        "basisAccessible": basis_accessible,
        "policyEpoch": policy_epoch,
    }))?;
    let id = PrefixedUlid::generate("cfg")?;
    db.execute(
        "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
         VALUES(?1,?2,?3,?4,?5,'json',?6,?3) \
         ON CONFLICT(org_id,key) DO UPDATE SET value=excluded.value,declaration_version=excluded.declaration_version,updated_at=excluded.updated_at",
        params![id.as_str(), org_id.as_str(), NOW, key, val, policy_epoch as i64],
    )?;
    Ok(())
}

fn seed_snapshot(db: &Connection, org_id: &OrgId, snap_id: &str, as_of_day: &str) -> Test {
    db.execute(
        "INSERT INTO trs_cash_forecast_snap(id,org_id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs) \
         VALUES(?1,?2,?3,30,'RUB',28000000,0,-19000000,-19000000,-19000000,'2026-12-28','2026-12-28','2026-12-28','[]','Z125','[]','[]')",
        params![snap_id, org_id.as_str(), as_of_day],
    )?;
    Ok(())
}

fn seed_base_fixture(
    db: &Connection,
    org_a: &OrgId,
    tenant_a: &TenantId,
    org_b: &OrgId,
    tenant_b: &TenantId,
    maker: &ActorId,
    viewer_decider: &ActorId,
    with_snapshot: bool,
) -> Test {
    init_schema(db)?;
    seed_org(db, org_a, tenant_a, "Org A")?;
    seed_org(db, org_b, tenant_b, "Org B")?;
    let org = org_a.as_str();
    db.execute(
        "INSERT INTO ref_direction(id,org_id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Rent','rent',1,'/')",
        params![DIR_RENT, org],
    )?;
    db.execute(
        "INSERT INTO ref_direction(id,org_id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Ops','ops',1,'/')",
        params![DIR_OTHER, org],
    )?;
    db.execute(
        "INSERT INTO ref_article(id,org_id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) \
         VALUES(?1,?2,1,'Rent expense','rent expense',1,'/',1,'EXPENSE','DEDUCTIBLE')",
        params![ART_RENT, org],
    )?;
    db.execute(
        "INSERT INTO bnk_connection(id,org_id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'tochka','local')",
        params![CONN_1, org],
    )?;
    db.execute(
        "INSERT INTO bnk_account(id,org_id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,'40702810000000000139','044525225','RUB')",
        params![ACC_1, org, CONN_1],
    )?;
    db.execute(
        "INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) \
         VALUES(?1,?2,1,'LEGAL_ENTITY','Landlord A','landlord a','{}',1,0,'/')",
        params![PTY_1, org],
    )?;
    // Budget line for Z139 rent remainder (18M total, 7M paid R, 11M unpaid)
    db.execute(
        "INSERT INTO trs_bdds_limit(id,org_id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',50000000,11000000,7000000,'SIGNAL')",
        params![LIM_1, org],
    )?;
    db.execute(
        "INSERT INTO trs_budget_scope(id,org_id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",
        params![LIM_1, org, DIR_RENT, ART_RENT],
    )?;
    db.execute(
        "INSERT INTO trs_payment_request(id,org_id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold) \
         VALUES(?1,?2,?3,?4,?5,?6,'40702810999999999139','RUB','2026-12-28',5,1,18000000,'{}',7000000,'PARTIALLY_PAID',0)",
        params![PAY_RENT, org, LIM_1, ACC_1, PTY_1, maker.as_str()],
    )?;
    // Second distinct obligation in DIR_OTHER for second-value check (6_500_000)
    db.execute(
        "INSERT INTO trs_bdds_limit(id,org_id,currency_code,limit_minor,reserved_minor,consumed_minor,policy) VALUES(?1,?2,'RUB',20000000,6500000,0,'SIGNAL')",
        params![LIM_2, org],
    )?;
    db.execute(
        "INSERT INTO trs_budget_scope(id,org_id,direction_id,article_id,period_month) VALUES(?1,?2,?3,?4,'2026-12')",
        params![LIM_2, org, DIR_OTHER, ART_RENT],
    )?;
    db.execute(
        "INSERT INTO trs_payment_request(id,org_id,limit_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,planned_day,statutory_priority_21,priority_bucket,amount_minor,settled_rows_jcs,paid_minor,state,bec_quarantine_hold) \
         VALUES(?1,?2,?3,?4,?5,?6,'40702810999999999140','RUB','2026-12-29',5,2,6500000,'{}',0,'APPROVED_IN_CALENDAR',0)",
        params![PAY_SECOND, org, LIM_2, ACC_1, PTY_1, maker.as_str()],
    )?;
    if with_snapshot {
        seed_snapshot(db, org_a, SNAP_V1, "2026-12-28")?;
    }
    seed_grant(db, org_a, maker, true, false, true, 7)?;
    // Actor with view + decide rights, but WITHOUT independent request right.
    seed_grant(db, org_a, viewer_decider, false, true, true, 7)?;
    Ok(())
}

fn deferral_count(db: &Connection, org_id: &OrgId) -> Test<i64> {
    Ok(db.query_row(
        "SELECT COUNT(*) FROM org_setting WHERE org_id=?1 AND key LIKE 'treasury.deferral.attempt.%'",
        [org_id.as_str()],
        |r| r.get(0),
    )?)
}

fn run_req(
    db: &Connection,
    ctx: &TenantCtx,
    payload: &Value,
    idem: &str,
) -> Result<Value, ProblemDetails> {
    let mut call_ctx = ctx.clone();
    call_ctx.correlation_id = CommandReceiptId::generate();
    let raw = tax::command(db, &call_ctx, DEFERRAL_REQUEST, payload, idem, NOW)?;
    serde_json::from_str(&raw).map_err(|e| {
        ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
            .with_status(422)
    })
}

fn run_lookup(
    db: &Connection,
    ctx: &TenantCtx,
    attempt_key: &str,
) -> Result<Value, ProblemDetails> {
    let page = tax::query(
        db,
        ctx,
        DEFERRAL_LOOKUP,
        &json!({ "attemptKey": attempt_key }),
        NOW,
    )?;
    Ok(page.data)
}

/// Z139 + new session recovery + second value + zero mutation on real file-backed SQLite 3.54.
#[tokio::test]
async fn sqlite_deferral_request_z139_persists_across_new_session_and_keeps_calendar_untouched()
-> Test {
    let t0 = Instant::now();
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("deferral_z139.db");
    let org_a = OrgId::from_parts(1, 0, 1);
    let tenant_a = TenantId::from_parts(1, 0, 2);
    let org_b = OrgId::from_parts(1, 0, 9);
    let tenant_b = TenantId::from_parts(1, 0, 10);
    let maker = ActorId::from_parts(1, 0, 3);
    let viewer_decider = ActorId::from_parts(1, 0, 4);

    let req_payload = json!({
        "attemptKey": "z139-defer-rent-0001",
        "obligationId": PAY_RENT,
        "sourceDay": "2026-12-28",
        "requestedDay": "2026-12-30",
        "reason": "align_with_incoming_settlement",
        "snapshotId": SNAP_V1,
        "requestedRemainder": { "minor": "11000000", "currency": "RUB" },
    });

    // Session 1: seed, reject view+decide-only actor, register once, replay, reject mismatch.
    let deferral_id: String;
    {
        let host = open_host(&db_path)?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        seed_base_fixture(
            db,
            &org_a,
            &tenant_a,
            &org_b,
            &tenant_b,
            &maker,
            &viewer_decider,
            true,
        )?;

        let decider_ctx = ctx_for(
            org_a.clone(),
            tenant_a.clone(),
            viewer_decider.clone(),
            "cfo",
            "*",
            true,
            7,
        );
        let denied = run_req(db, &decider_ctx, &req_payload, "idem-deny-1").unwrap_err();
        assert_eq!(denied.status, 403);
        assert_eq!(denied.code, "aifina.treasury.deferral_request_forbidden");
        assert_eq!(deferral_count(db, &org_a)?, 0);

        let maker_ctx = ctx_for(
            org_a.clone(),
            tenant_a.clone(),
            maker.clone(),
            "bank_treasury_operator",
            "*",
            true,
            7,
        );
        let created = run_req(db, &maker_ctx, &req_payload, "idem-z139-1")?;
        assert_eq!(created["status"], "PENDING_TREASURER");
        assert_eq!(created["effectiveDay"], "2026-12-28");
        assert_eq!(created["requestedDay"], "2026-12-30");
        assert_eq!(created["idempotencyReplayed"], false);
        assert_eq!(created["linkConfirmed"], true);
        assert_eq!(created["isPromise"], false);
        assert!(
            created["intentDigest"]
                .as_str()
                .is_some_and(|s| s.starts_with("sha256:") && s.len() == 71)
        );
        deferral_id = created["deferralId"]
            .as_str()
            .ok_or("deferralId")?
            .to_owned();

        // Exact replay returns same record with zero extra rows.
        let replay = run_req(db, &maker_ctx, &req_payload, "idem-z139-2")?;
        assert_eq!(replay["deferralId"], deferral_id);
        assert_eq!(replay["idempotencyReplayed"], true);
        assert_eq!(deferral_count(db, &org_a)?, 1);

        // Tampered payload with same attempt key -> 409 payload_mismatch.
        let mut mutated = req_payload.clone();
        mutated["requestedDay"] = json!("2026-12-31");
        let mismatch = run_req(db, &maker_ctx, &mutated, "idem-z139-3").unwrap_err();
        assert_eq!(mismatch.status, 409);
        assert_eq!(mismatch.code, "aifina.idempotency.payload_mismatch");
        assert_eq!(deferral_count(db, &org_a)?, 1);

        // Second distinct value (6_500_000 on 2026-12-29 -> 2026-12-31).
        let second_payload = json!({
            "attemptKey": "z139-second-value-0002",
            "obligationId": PAY_SECOND,
            "sourceDay": "2026-12-29",
            "requestedDay": "2026-12-31",
            "reason": "shift_secondary_vendor",
            "snapshotId": SNAP_V1,
            "requestedRemainder": { "minor": "6500000", "currency": "RUB" },
        });
        let second = run_req(db, &maker_ctx, &second_payload, "idem-z139-second")?;
        assert_eq!(second["requestedRemainder"]["minor"], "6500000");
        assert_eq!(second["effectiveDay"], "2026-12-29");
        assert_eq!(deferral_count(db, &org_a)?, 2);

        tx.commit()?;
    }

    // Session 2 (brand new DB handle reopened from disk): verify recovery, foreign org, and zero mutations.
    {
        let host2 = open_host(&db_path)?;
        let tx = host2.begin_immediate_write().await?;
        let db = tx.conn()?;

        let maker_ctx = ctx_for(
            org_a.clone(),
            tenant_a.clone(),
            maker.clone(),
            "bank_treasury_operator",
            "*",
            true,
            7,
        );
        let recovered = run_lookup(db, &maker_ctx, "z139-defer-rent-0001")?;
        assert_eq!(recovered["deferralId"], deferral_id);
        assert_eq!(recovered["currentRemainder"]["minor"], "11000000");
        assert_eq!(recovered["currentPlannedDay"], "2026-12-28");
        assert_eq!(recovered["latestSnapshotId"], SNAP_V1);
        assert_eq!(recovered["linkConfirmed"], true);
        assert_eq!(recovered["isPromise"], false);

        // Foreign org receives null (zero leakage).
        let foreign_ctx = ctx_for(
            org_b,
            tenant_b,
            maker,
            "bank_treasury_operator",
            "*",
            true,
            7,
        );
        let foreign = run_lookup(db, &foreign_ctx, "z139-defer-rent-0001")?;
        assert!(foreign.is_null());

        // Original payment request and budget balances are completely untouched.
        let (planned_day, paid_minor, state): (String, i64, String) = db.query_row(
            "SELECT planned_day, paid_minor, state FROM trs_payment_request WHERE org_id=?1 AND id=?2",
            params![org_a.as_str(), PAY_RENT],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        assert_eq!(planned_day, "2026-12-28");
        assert_eq!(paid_minor, 7_000_000);
        assert_eq!(state, "PARTIALLY_PAID");

        let (reserved, consumed): (i64, i64) = db.query_row(
            "SELECT reserved_minor, consumed_minor FROM trs_bdds_limit WHERE org_id=?1 AND id=?2",
            params![org_a.as_str(), LIM_1],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        assert_eq!((reserved, consumed), (11_000_000, 7_000_000));
        tx.commit()?;
    }

    println!("B45A_SQLITE_Z139_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}

/// Z140 on real file-backed SQLite 3.54: unconfirmed link -> dated calc without promise (0 writes),
/// snapshot drift, concurrent partial payment reducing remainder, basis revocation hiding details,
/// and recovery after re-grant.
#[tokio::test]
async fn sqlite_deferral_request_z140_handles_unconfirmed_link_drift_and_basis_revocation() -> Test
{
    let t0 = Instant::now();
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("deferral_z140.db");
    let org_a = OrgId::from_parts(1, 0, 1);
    let tenant_a = TenantId::from_parts(1, 0, 2);
    let org_b = OrgId::from_parts(1, 0, 9);
    let tenant_b = TenantId::from_parts(1, 0, 10);
    let maker = ActorId::from_parts(1, 0, 3);
    let viewer_decider = ActorId::from_parts(1, 0, 4);

    let base_req = json!({
        "attemptKey": "z140-defer-key-0001",
        "obligationId": PAY_RENT,
        "sourceDay": "2026-12-28",
        "requestedDay": "2026-12-30",
        "reason": "postpone_balance",
        "snapshotId": SNAP_V1,
        "requestedRemainder": { "minor": "11000000", "currency": "RUB" },
    });

    {
        let host = open_host(&db_path)?;
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        seed_base_fixture(
            db,
            &org_a,
            &tenant_a,
            &org_b,
            &tenant_b,
            &maker,
            &viewer_decider,
            false,
        )?;
        let maker_ctx = ctx_for(
            org_a.clone(),
            tenant_a.clone(),
            maker.clone(),
            "bank_treasury_operator",
            "*",
            true,
            7,
        );

        // 1. Unconfirmed link (no confirmed forecast snapshot in DB): dated calc without promise, 0 writes.
        let calc = run_req(db, &maker_ctx, &base_req, "idem-z140-unconfirmed")?;
        assert_eq!(calc["status"], "UNVERIFIED_LINK_DATED_CALC");
        assert_eq!(calc["isPromise"], false);
        assert_eq!(calc["linkConfirmed"], false);
        assert_eq!(calc["deferralRegistered"], false);
        assert_eq!(calc["observedRemainder"]["minor"], "11000000");
        assert_eq!(calc["asOfDay"], "2026-12-28");
        assert_eq!(deferral_count(db, &org_a)?, 0);

        // 2. Publish SNAP_V1 and SNAP_V2 -> stale SNAP_V1 rejected with 409 snapshot_version_changed.
        seed_snapshot(db, &org_a, SNAP_V1, "2026-12-28")?;
        seed_snapshot(db, &org_a, SNAP_V2, "2026-12-28")?;
        let stale = run_req(db, &maker_ctx, &base_req, "idem-z140-stale").unwrap_err();
        assert_eq!(stale.status, 409);
        assert_eq!(stale.code, "aifina.treasury.snapshot_version_changed");
        assert_eq!(deferral_count(db, &org_a)?, 0);

        // 3. Concurrent payment lowers unpaid remainder from 11M to 9M -> request for 11M rejected.
        db.execute(
            "UPDATE trs_payment_request SET paid_minor=9000000 WHERE org_id=?1 AND id=?2",
            params![org_a.as_str(), PAY_RENT],
        )?;
        let mut snap_v2_old_amt = base_req.clone();
        snap_v2_old_amt["snapshotId"] = json!(SNAP_V2);
        let drift = run_req(db, &maker_ctx, &snap_v2_old_amt, "idem-z140-drift").unwrap_err();
        assert_eq!(drift.status, 409);
        assert_eq!(drift.code, "aifina.treasury.remainder_changed");
        assert_eq!(deferral_count(db, &org_a)?, 0);

        // 4. Register fresh request for actual remainder 9M on SNAP_V2.
        let fresh_req = json!({
            "attemptKey": "z140-defer-key-0002",
            "obligationId": PAY_RENT,
            "sourceDay": "2026-12-28",
            "requestedDay": "2026-12-30",
            "reason": "postpone_actual_balance",
            "snapshotId": SNAP_V2,
            "requestedRemainder": { "minor": "9000000", "currency": "RUB" },
        });
        let created = run_req(db, &maker_ctx, &fresh_req, "idem-z140-fresh")?;
        assert_eq!(created["requestedRemainder"]["minor"], "9000000");
        assert_eq!(created["status"], "PENDING_TREASURER");

        // 5. Revoke basis access (p7 -> p8) before reading response -> 403, zero details leaked.
        seed_grant(db, &org_a, &maker, true, false, false, 8)?;
        let revoked_ctx = ctx_for(
            org_a.clone(),
            tenant_a.clone(),
            maker.clone(),
            "bank_treasury_operator",
            "*",
            true,
            8,
        );
        let hidden = run_lookup(db, &revoked_ctx, "z140-defer-key-0002").unwrap_err();
        assert_eq!(hidden.status, 403);
        assert_eq!(hidden.code, "aifina.treasury.basis_access_denied");
        assert!(!hidden.detail.contains("9000000"));
        assert!(!hidden.detail.contains("2026-12-30"));
        assert!(!hidden.detail.contains(SNAP_V2));

        // 6. Restore grant (p9), but revoke sensitive/direction visibility -> still 403 zero leakage.
        seed_grant(db, &org_a, &maker, true, false, true, 9)?;
        let no_sensitive_ctx = ctx_for(
            org_a.clone(),
            tenant_a.clone(),
            maker.clone(),
            "bank_treasury_operator",
            DIR_RENT,
            false,
            9,
        );
        let hidden_scope = run_lookup(db, &no_sensitive_ctx, "z140-defer-key-0002").unwrap_err();
        assert_eq!(hidden_scope.status, 403);
        assert_eq!(hidden_scope.code, "aifina.treasury.basis_access_denied");
        assert!(!hidden_scope.detail.contains("9000000"));
        assert!(!hidden_scope.detail.contains("2026-12-30"));

        tx.commit()?;
    }

    // Reopen in new session with restored access (p9) -> exact persisted request recovered.
    {
        let host2 = open_host(&db_path)?;
        let tx = host2.begin_immediate_write().await?;
        let db = tx.conn()?;
        let restored_ctx = ctx_for(
            org_a,
            tenant_a,
            maker,
            "bank_treasury_operator",
            DIR_RENT,
            true,
            9,
        );
        let recovered = run_lookup(db, &restored_ctx, "z140-defer-key-0002")?;
        assert_eq!(recovered["requestedRemainder"]["minor"], "9000000");
        assert_eq!(recovered["currentRemainder"]["minor"], "9000000");
        assert_eq!(recovered["latestSnapshotId"], SNAP_V2);
        assert_eq!(recovered["policyEpoch"], 9);
        tx.commit()?;
    }

    println!("B45A_SQLITE_Z140_SECS={:.6}", t0.elapsed().as_secs_f64());
    Ok(())
}
