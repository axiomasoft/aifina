//! Verify PostgreSQL 19 bank statement acceptance durability, concurrency, RLS, and contract compatibility.
#![forbid(unsafe_code)]

#[expect(dead_code, reason = "Reuse shared bank parent seed")]
#[path = "../../aifina-api/tests/support/bank_day.rs"]
mod bank_day;
#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, JournalEntryId,
    Money, PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};
use aifina_store_pg::{TenantPrologueCtx, adapters::tax, begin_write_tx};
use aifina_testkit::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
use aifina_treasury::{
    dedup::{StatementDedupEngine, StatementScope},
    statement_import::{
        ACCEPT_COMMAND, CoverageStatus, INTERACTIVE_IMPORT_VERSION, READ_RECEIPT_QUERY,
    },
};
use pg_databases::TestDatabases;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, PgPool};
use std::time::{Duration, Instant};
use support::metadata_database::{apply_dp_ddl, seed_pg_org_and_accounts};
use tokio::sync::oneshot;

type Test = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const TENANT_A: &str = "ten_01J00000000000000000000001";
const TENANT_B: &str = "ten_01J00000000000000000000002";
const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_SIBLING: &str = "org_01J00000000000000000000002";
const ORG_FOREIGN: &str = "org_01J00000000000000000000003";
const DAY0: &str = "2026-12-20";
const DAY1: &str = "2026-12-21";

fn scope(org: &str, tenant: &str) -> TenantPrologueCtx {
    TenantPrologueCtx {
        org_id: org.into(),
        tenant_id: tenant.into(),
        actor_id: ActorId::from_parts(1, 0, 3).to_string(),
        active_persona: "builtin.chief_accountant".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    }
}

fn tenant_ctx(
    p: &TenantPrologueCtx,
) -> Result<TenantCtx, Box<dyn std::error::Error + Send + Sync>> {
    Ok(TenantCtx {
        org_id: p.org_id.parse()?,
        tenant_id: p.tenant_id.parse()?,
        actor_id: p.actor_id.parse()?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::from_parts(1, 0, 4),
        active_role_id: p.active_persona.clone(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn entry_val(
    ext: &str,
    sbp: &str,
    mutable: bool,
    date: &str,
    minor: i64,
    purpose: &str,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let entry = RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: mutable,
        rrn: None,
        sbp_trx_id: Some(sbp.into()),
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: BusinessDate::parse(date)?,
        amount: Money::new(minor, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Synthetic Counterparty".into(),
        counterparty_inn: "0000000000".into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    };
    Ok(serde_json::to_value(entry)?)
}

fn accept_payload(
    source_sha: &str,
    intent_key: &str,
    expected_preview_version: u64,
    selected_indices: Vec<u32>,
    accept_enabled: bool,
    contract_version: &str,
) -> Result<Value, Box<dyn std::error::Error + Send + Sync>> {
    let period = DateRange::new(BusinessDate::parse(DAY1)?, BusinessDate::parse(DAY1)?)?;
    Ok(json!({
        "connectionId": bank_day::CONN,
        "accountId": bank_day::BANK,
        "period": period,
        "sourceSha256": source_sha,
        "intentKey": intent_key,
        "expectedPreviewVersion": expected_preview_version,
        "isPartialSource": false,
        "entries": [
            entry_val("ext-r", "sbp-r", true, DAY1, 7_000_000, "Rent R")?,
            entry_val("ext-u", "sbp-u", true, DAY1, 7_000_000, "Service U")?
        ],
        "selectedIndices": selected_indices,
        "lineReasons": {},
        "requestedCoverage": CoverageStatus::Complete,
        "acceptedAtMs": 10_000,
        "acceptEnabled": accept_enabled,
        "contractVersion": contract_version
    }))
}

async fn bootstrap_pg(
    db_name: &'static str,
) -> Result<(TestDatabases, String, JournalEntryId), Box<dyn std::error::Error + Send + Sync>> {
    let pg = TestDatabases::create("bank-statement-accept-pg", db_name, None, async |pool| {
        apply_dp_ddl(pool).await?;
        tax::migrate(pool).await.map_err(|e| e.to_string())?;
        Ok(())
    })
    .await?;
    let admin = pg.superuser(pg.src_db).await?;
    for (org, ten) in [
        (ORG_A, TENANT_A),
        (ORG_SIBLING, TENANT_A),
        (ORG_FOREIGN, TENANT_B),
    ] {
        seed_pg_org_and_accounts(&admin, ten, org, 1, "ACTIVE", false).await?;
    }
    let runtime_dsn = pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw");
    let pool = PgPool::connect(&runtime_dsn).await?;
    let owner = scope(ORG_A, TENANT_A);

    // Seed accounts, one statutory journal entry (for R document link), and a legacy prior import.
    let journal_id = JournalEntryId::generate();
    let mut tx = begin_write_tx(&pool, &owner).await?;
    let mut seed_sql = cash_and_receivable_accounts(ORG_A, "RUB");
    seed_sql.push_str(&bank_day::parents(ORG_A));
    let mut jf = JournalFixture::new(
        ORG_A,
        "operator",
        journal_id.as_str(),
        DAY1,
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    jf.statutory = true;
    jf.amount = 7_000_000;
    seed_sql.push_str(&jf.sql()?.complete());
    sqlx::raw_sql(AssertSqlSafe(seed_sql))
        .execute(tx.conn())
        .await?;

    let legacy_imp = "pay_01J00000000000000000000091";
    let legacy_tx: PrefixedUlid = "pay_01J00000000000000000000092".parse()?;
    let legacy_sha = "1".repeat(64);
    let legacy_scope = StatementScope {
        org: ORG_A.parse()?,
        account: bank_day::BANK.parse()?,
    };
    let legacy_entry = RawBankStatementEntry {
        external_entry_id: "legacy-ext-0".into(),
        provider_tx_id_mutable: false,
        rrn: None,
        sbp_trx_id: Some("sbp-legacy-0".into()),
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: BusinessDate::parse(DAY0)?,
        amount: Money::new(500_000, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Synthetic Legacy".into(),
        counterparty_inn: "0000000000".into(),
        purpose: "Legacy prior import".into(),
        occurrence_seq: 0,
    };
    let legacy_row =
        StatementDedupEngine::merge_complete_with_ids(&legacy_scope, &[], &[legacy_entry], || {
            legacy_tx.clone()
        })?
        .rows
        .pop()
        .ok_or("legacy row")?;
    sqlx::query(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
         VALUES($1,$2,$3,$4,$5,$5)",
    )
    .bind(ORG_A)
    .bind(legacy_imp)
    .bind(bank_day::BANK)
    .bind(&legacy_sha)
    .bind(DAY0)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id,provider_tx_id_mutable,sbp_trx_id,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
         VALUES($1,$2,$3,$4,$5,500000,'RUB',FALSE,'legacy-ext-0',FALSE,'sbp-legacy-0',$6,0,$7,'POSTED_SETTLED','Synthetic Legacy','0000000000','Legacy prior import')",
    )
    .bind(ORG_A)
    .bind(legacy_row.id.as_str())
    .bind(bank_day::BANK)
    .bind(legacy_imp)
    .bind(DAY0)
    .bind(legacy_row.econ_fp_sha256.as_str())
    .bind(legacy_row.dedup_slot_key.as_str())
    .execute(tx.conn())
    .await?;
    tx.commit().await?;
    pool.close().await;

    // Re-run standard PG migration on a DB that already contains legacy imports (idempotent).
    tax::migrate(&admin).await?;
    admin.close().await;
    Ok((pg, runtime_dsn, journal_id))
}

#[tokio::test]
async fn z110_pg_legacy_imports_lost_reply_relogin_and_replay_with_new_key() -> Test {
    let (_pg, dsn, journal_id) = bootstrap_pg("b27c_z110").await?;
    let owner = scope(ORG_A, TENANT_A);
    let ctx = tenant_ctx(&owner)?;
    let source_sha = "d".repeat(64);
    let req1 = accept_payload(
        &source_sha,
        "intent-pg-z110-1",
        1,
        vec![0, 1],
        true,
        INTERACTIVE_IMPORT_VERSION,
    )?;

    let pool1 = PgPool::connect(&dsn).await?;
    let receipt1: Value = {
        let mut tx = begin_write_tx(&pool1, &owner).await?;
        for table in ["bnk_statement_import", "bnk_statement_tx", "bnk_sync_job"] {
            let active: bool = sqlx::query_scalar(
                "SELECT relrowsecurity AND relforcerowsecurity AND row_security_active(oid)
                 FROM pg_class WHERE oid = $1::regclass",
            )
            .bind(table)
            .fetch_one(tx.conn())
            .await?;
            assert!(active, "FORCE RLS must be active on {table}");
        }
        let raw =
            tax::command(tx.conn(), &ctx, ACCEPT_COMMAND, &req1, "cmd-z110-1", 10_000).await?;
        let rec: Value = serde_json::from_str(&raw)?;
        assert_eq!(rec["addedIds"].as_array().map(Vec::len), Some(2));
        assert_eq!(rec["duplicateIds"].as_array().map(Vec::len), Some(0));
        assert_eq!(rec["lastConfirmedVersion"].as_u64(), Some(2));
        let r_id = rec["addedIds"][0].as_str().ok_or("missing R id")?;
        sqlx::query("UPDATE bnk_statement_tx SET journal_entry_id=$3 WHERE org_id=$1 AND id=$2")
            .bind(ORG_A)
            .bind(r_id)
            .bind(journal_id.as_str())
            .execute(tx.conn())
            .await?;
        tx.commit().await?;
        rec
    };
    // Simulate lost reply and complete disconnect by closing the pool.
    pool1.close().await;

    // Re-login with a brand-new PgPool and measure recovery time.
    let recovery_started = Instant::now();
    let pool2 = PgPool::connect(&dsn).await?;
    let r_id = receipt1["addedIds"][0].as_str().ok_or("missing R id")?;
    {
        let mut tx = begin_write_tx(&pool2, &owner).await?;
        let found = tax::query(
            tx.conn(),
            &ctx,
            READ_RECEIPT_QUERY,
            &json!({"intentKey": "intent-pg-z110-1"}),
            11_000,
        )
        .await?;
        assert_eq!(found.data["receiptId"], receipt1["receiptId"]);
        assert_eq!(found.data["addedIds"], receipt1["addedIds"]);
        let txs = tax::query(tx.conn(), &ctx, "bank.transactions", &json!({}), 11_000).await?;
        let arr = txs.data.as_array().ok_or("transactions array")?;
        assert_eq!(arr.len(), 3); // 1 legacy + R + U
        assert!(
            arr.iter()
                .any(|row| row["id"] == "pay_01J00000000000000000000092")
        );
        let r_journal: Option<String> = sqlx::query_scalar(
            "SELECT journal_entry_id FROM bnk_statement_tx WHERE org_id=$1 AND id=$2",
        )
        .bind(ORG_A)
        .bind(r_id)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(r_journal.as_deref(), Some(journal_id.as_str()));
        tx.rollback().await?;
    }
    let recovery_secs = recovery_started.elapsed().as_secs_f64();
    eprintln!("z110_pg recovery_secs={recovery_secs:.4}");
    assert!(recovery_secs < 5.0, "recovery took {recovery_secs:.3}s");

    // Replay the exact same bytes with a NEW intentKey.
    let req2 = accept_payload(
        &source_sha,
        "intent-pg-z110-2",
        2,
        vec![0, 1],
        true,
        INTERACTIVE_IMPORT_VERSION,
    )?;
    {
        let mut tx = begin_write_tx(&pool2, &owner).await?;
        let raw2 =
            tax::command(tx.conn(), &ctx, ACCEPT_COMMAND, &req2, "cmd-z110-2", 12_000).await?;
        let rec2: Value = serde_json::from_str(&raw2)?;
        assert_eq!(rec2["addedIds"].as_array().map(Vec::len), Some(0));
        assert_eq!(rec2["duplicateIds"].as_array().map(Vec::len), Some(2));
        let src_imports: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM bnk_statement_import WHERE org_id=$1 AND account_id=$2 AND source_sha256=$3",
        )
        .bind(ORG_A)
        .bind(bank_day::BANK)
        .bind(&source_sha)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(src_imports, 1);
        let total_imports: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM bnk_statement_import WHERE org_id=$1 AND account_id=$2",
        )
        .bind(ORG_A)
        .bind(bank_day::BANK)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(total_imports, 2); // 1 legacy + 1 source S
        let r_journal: Option<String> = sqlx::query_scalar(
            "SELECT journal_entry_id FROM bnk_statement_tx WHERE org_id=$1 AND id=$2",
        )
        .bind(ORG_A)
        .bind(r_id)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(r_journal.as_deref(), Some(journal_id.as_str()));
        tx.commit().await?;
    }
    pool2.close().await;
    Ok(())
}

#[tokio::test]
async fn z119_pg_mid_tx_abort_concurrent_race_winner_disconnect_and_rls() -> Test {
    let (pg, dsn, _journal_id) = bootstrap_pg("b27c_z119").await?;
    let owner = scope(ORG_A, TENANT_A);
    let ctx = tenant_ctx(&owner)?;
    let source_sha = "e".repeat(64);
    let req_winner = accept_payload(
        &source_sha,
        "intent-pg-z119-winner",
        1,
        vec![0, 1],
        true,
        INTERACTIVE_IMPORT_VERSION,
    )?;

    // 1. Mid-TX abort after row 1 (via temporary PG trigger failing on row 2 sbp-u).
    let admin = pg.superuser("b27c_z119").await?;
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION public.test_abort_second_row() RETURNS trigger LANGUAGE plpgsql AS $$
         BEGIN
             IF NEW.sbp_trx_id = 'sbp-u' THEN
                 RAISE EXCEPTION 'simulated mid-tx abort after row 1';
             END IF;
             RETURN NEW;
         END;
         $$;
         CREATE TRIGGER trg_test_abort_second_row
         BEFORE INSERT ON public.bnk_statement_tx
         FOR EACH ROW EXECUTE FUNCTION public.test_abort_second_row();",
    )
    .execute(&admin)
    .await?;

    let pool_abort = PgPool::connect(&dsn).await?;
    {
        let mut tx = begin_write_tx(&pool_abort, &owner).await?;
        let err = tax::command(
            tx.conn(),
            &ctx,
            ACCEPT_COMMAND,
            &req_winner,
            "cmd-z119-abort",
            20_000,
        )
        .await
        .expect_err("row 2 trigger must abort acceptance");
        assert!(err.status >= 400);
        tx.rollback().await?;
    }
    sqlx::raw_sql(
        "DROP TRIGGER trg_test_abort_second_row ON public.bnk_statement_tx;
         DROP FUNCTION public.test_abort_second_row();",
    )
    .execute(&admin)
    .await?;
    admin.close().await;

    // Verify 0 partial rows, 0 imports for S, 0 receipts; legacy row intact.
    {
        let mut tx = begin_write_tx(&pool_abort, &owner).await?;
        let cnt: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM bnk_statement_tx WHERE org_id=$1 AND account_id=$2",
        )
        .bind(ORG_A)
        .bind(bank_day::BANK)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(cnt, 1); // only legacy
        let found = tax::query(
            tx.conn(),
            &ctx,
            READ_RECEIPT_QUERY,
            &json!({"intentKey": "intent-pg-z119-winner"}),
            20_500,
        )
        .await?;
        assert!(found.data.is_null());
        tx.rollback().await?;
    }
    pool_abort.close().await;

    // 2. Concurrent confirmation of two versions in separate transactions; disconnect winner after commit.
    let winner_pool = PgPool::connect(&dsn).await?;
    let loser_pool = PgPool::connect(&dsn).await?;
    let reader_pool = PgPool::connect(&dsn).await?;

    let (winner_ready_tx, winner_ready_rx) = oneshot::channel::<()>();
    let (release_winner_tx, release_winner_rx) = oneshot::channel::<()>();

    let w_owner = owner.clone();
    let w_ctx = ctx.clone();
    let w_req = req_winner.clone();
    let winner_task = tokio::spawn(async move {
        let mut tx = begin_write_tx(&winner_pool, &w_owner).await?;
        let raw = tax::command(
            tx.conn(),
            &w_ctx,
            ACCEPT_COMMAND,
            &w_req,
            "cmd-z119-win",
            21_000,
        )
        .await?;
        let rec: Value = serde_json::from_str(&raw)?;
        let _ = winner_ready_tx.send(());
        let _ = release_winner_rx.await;
        tx.commit().await?;
        // Immediately drop winner's connection/pool (simulate connection break right after commit).
        winner_pool.close().await;
        Ok::<Value, Box<dyn std::error::Error + Send + Sync>>(rec)
    });

    winner_ready_rx
        .await
        .map_err(|_| "winner_task failed before signaling ready")?;

    // While winner holds the uncommitted transaction, peer reader sees 0 uncommitted rows/receipts.
    {
        let mut tx = begin_write_tx(&reader_pool, &owner).await?;
        let cnt: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM bnk_statement_tx WHERE org_id=$1 AND account_id=$2",
        )
        .bind(ORG_A)
        .bind(bank_day::BANK)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(
            cnt, 1,
            "uncommitted winner rows must not be visible to peer"
        );
        let found = tax::query(
            tx.conn(),
            &ctx,
            READ_RECEIPT_QUERY,
            &json!({"intentKey": "intent-pg-z119-winner"}),
            21_100,
        )
        .await?;
        assert!(found.data.is_null());
        tx.rollback().await?;
    }
    reader_pool.close().await;

    // Spawn concurrent loser on second connection attempting stale version 1 on same account.
    let l_owner = owner.clone();
    let l_ctx = ctx.clone();
    let l_req = accept_payload(
        &source_sha,
        "intent-pg-z119-loser",
        1,
        vec![0, 1],
        true,
        INTERACTIVE_IMPORT_VERSION,
    )?;
    let loser_task = tokio::spawn(async move {
        let mut tx = begin_write_tx(&loser_pool, &l_owner)
            .await
            .map_err(|e| e.to_problem_details())?;
        let res = tax::command(
            tx.conn(),
            &l_ctx,
            ACCEPT_COMMAND,
            &l_req,
            "cmd-z119-lose",
            21_200,
        )
        .await;
        let _ = tx.rollback().await;
        loser_pool.close().await;
        res
    });

    // Give loser time to block on pg_advisory_xact_lock, then commit and disconnect winner.
    tokio::time::sleep(Duration::from_millis(80)).await;
    let _ = release_winner_tx.send(());

    let winner_rec = winner_task.await??;
    assert_eq!(winner_rec["addedIds"].as_array().map(Vec::len), Some(2));
    assert_eq!(winner_rec["lastConfirmedVersion"].as_u64(), Some(2));

    let loser_err = loser_task
        .await?
        .expect_err("concurrent loser must see stale preview after winner commits");
    assert_eq!(loser_err.status, 409);
    assert_eq!(loser_err.code, "aifina.bank.stale_preview");

    // 3. Re-login on fresh pool: verify receipt, idempotent replay, and body conflict.
    let recovery_started = Instant::now();
    let fresh_pool = PgPool::connect(&dsn).await?;
    {
        let mut tx = begin_write_tx(&fresh_pool, &owner).await?;
        let found = tax::query(
            tx.conn(),
            &ctx,
            READ_RECEIPT_QUERY,
            &json!({"intentKey": "intent-pg-z119-winner"}),
            22_000,
        )
        .await?;
        assert_eq!(found.data["receiptId"], winner_rec["receiptId"]);
        assert_eq!(found.data["addedIds"], winner_rec["addedIds"]);
        let cnt: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM bnk_statement_tx WHERE org_id=$1 AND account_id=$2",
        )
        .bind(ORG_A)
        .bind(bank_day::BANK)
        .fetch_one(tx.conn())
        .await?;
        assert_eq!(cnt, 3);

        let replay_raw = tax::command(
            tx.conn(),
            &ctx,
            ACCEPT_COMMAND,
            &req_winner,
            "cmd-z119-replay",
            22_100,
        )
        .await?;
        let replay: Value = serde_json::from_str(&replay_raw)?;
        assert_eq!(replay["replayed"], json!(true));
        assert_eq!(replay["receiptId"], winner_rec["receiptId"]);

        let tampered = accept_payload(
            &source_sha,
            "intent-pg-z119-winner",
            1,
            vec![0],
            true,
            INTERACTIVE_IMPORT_VERSION,
        )?;
        let body_err = tax::command(
            tx.conn(),
            &ctx,
            ACCEPT_COMMAND,
            &tampered,
            "cmd-z119-tampered",
            22_200,
        )
        .await
        .expect_err("same intentKey with different body must fail");
        assert_eq!(body_err.status, 409);
        assert_eq!(body_err.code, "aifina.idempotency.payload_mismatch");
        tx.rollback().await?;
    }
    let recovery_secs = recovery_started.elapsed().as_secs_f64();
    eprintln!("z119_pg recovery_secs={recovery_secs:.4}");
    assert!(recovery_secs < 5.0, "recovery took {recovery_secs:.3}s");

    // 4. Cross-organization isolation check (sibling org in same tenant + foreign org in foreign tenant).
    for other_scope in [scope(ORG_SIBLING, TENANT_A), scope(ORG_FOREIGN, TENANT_B)] {
        let other_ctx = tenant_ctx(&other_scope)?;
        let mut tx = begin_write_tx(&fresh_pool, &other_scope).await?;
        for table in ["bnk_statement_tx", "bnk_statement_import", "bnk_sync_job"] {
            let n: i64 = sqlx::query_scalar(AssertSqlSafe(format!("SELECT count(*) FROM {table}")))
                .fetch_one(tx.conn())
                .await?;
            assert_eq!(n, 0, "other org must see 0 rows in {table}");
        }
        let other_rec = tax::query(
            tx.conn(),
            &other_ctx,
            READ_RECEIPT_QUERY,
            &json!({"intentKey": "intent-pg-z119-winner"}),
            23_000,
        )
        .await?;
        assert!(other_rec.data.is_null());
        let other_txs = tax::query(
            tx.conn(),
            &other_ctx,
            "bank.transactions",
            &json!({}),
            23_000,
        )
        .await?;
        assert_eq!(other_txs.data, json!([]));
        let write_err = tax::command(
            tx.conn(),
            &other_ctx,
            ACCEPT_COMMAND,
            &req_winner,
            "cmd-z119-other-org",
            23_100,
        )
        .await
        .expect_err("cross-org write to Org A account must be rejected");
        assert_eq!(write_err.status, 422);
        tx.rollback().await?;
    }
    fresh_pool.close().await;
    Ok(())
}

#[tokio::test]
async fn z129_pg_upgrade_rollback_clean_session_and_incompatible_client() -> Test {
    let (_pg, dsn, _journal_id) = bootstrap_pg("b27c_z129").await?;
    let owner = scope(ORG_A, TENANT_A);
    let ctx = tenant_ctx(&owner)?;
    let source_sha = "f".repeat(64);
    let req = accept_payload(
        &source_sha,
        "intent-pg-z129-1",
        1,
        vec![0, 1],
        true,
        INTERACTIVE_IMPORT_VERSION,
    )?;

    // 1. Unfinished attempt before client upgrade (rolled back).
    let pool1 = PgPool::connect(&dsn).await?;
    {
        let mut tx = begin_write_tx(&pool1, &owner).await?;
        let _ = tax::command(
            tx.conn(),
            &ctx,
            ACCEPT_COMMAND,
            &req,
            "cmd-z129-pre",
            30_000,
        )
        .await?;
        tx.rollback().await?;
    }
    pool1.close().await;

    // 2. Upgraded compatible client commits acceptance.
    let pool2 = PgPool::connect(&dsn).await?;
    let committed: Value = {
        let mut tx = begin_write_tx(&pool2, &owner).await?;
        let raw = tax::command(
            tx.conn(),
            &ctx,
            ACCEPT_COMMAND,
            &req,
            "cmd-z129-commit",
            31_000,
        )
        .await?;
        let rec: Value = serde_json::from_str(&raw)?;
        assert_eq!(rec["addedIds"].as_array().map(Vec::len), Some(2));
        assert_eq!(rec["contractVersion"], json!(INTERACTIVE_IMPORT_VERSION));
        tx.commit().await?;
        rec
    };
    pool2.close().await;

    // 3. Clean session after rollback to previous compatible build (writes disabled, history readable).
    let pool3 = PgPool::connect(&dsn).await?;
    {
        let mut tx = begin_write_tx(&pool3, &owner).await?;
        let found = tax::query(
            tx.conn(),
            &ctx,
            READ_RECEIPT_QUERY,
            &json!({"intentKey": "intent-pg-z129-1", "contractVersion": "2"}),
            32_000,
        )
        .await?;
        assert_eq!(found.data["receiptId"], committed["receiptId"]);

        let disabled_req = accept_payload(
            &source_sha,
            "intent-pg-z129-disabled",
            2,
            vec![0, 1],
            false,
            INTERACTIVE_IMPORT_VERSION,
        )?;
        let disabled_err = tax::command(
            tx.conn(),
            &ctx,
            ACCEPT_COMMAND,
            &disabled_req,
            "cmd-z129-disabled",
            32_100,
        )
        .await
        .expect_err("rollback must stop new writes without deleting data");
        assert_eq!(disabled_err.status, 409);
        assert_eq!(disabled_err.code, "aifina.bank.accept_disabled");

        // 4. Incompatible client ("99") stopped before write and before query.
        let bad_req = accept_payload(&source_sha, "intent-pg-z129-v99", 2, vec![0, 1], true, "99")?;
        let write_err = tax::command(
            tx.conn(),
            &ctx,
            ACCEPT_COMMAND,
            &bad_req,
            "cmd-z129-v99",
            32_200,
        )
        .await
        .expect_err("incompatible client must be rejected before write");
        assert_eq!(write_err.status, 426);
        assert_eq!(write_err.code, "aifina.bank.unsupported_import_version");

        let read_err = tax::query(
            tx.conn(),
            &ctx,
            READ_RECEIPT_QUERY,
            &json!({"intentKey": "intent-pg-z129-1", "contractVersion": "99"}),
            32_300,
        )
        .await
        .expect_err("incompatible query client must be rejected");
        assert_eq!(read_err.status, 426);
        assert_eq!(read_err.code, "aifina.bank.unsupported_import_version");

        // Compatible build still reads history and receipt cleanly.
        let txs = tax::query(tx.conn(), &ctx, "bank.transactions", &json!({}), 32_400).await?;
        assert_eq!(txs.data.as_array().map(Vec::len), Some(3)); // legacy + R + U preserved
        tx.rollback().await?;
    }
    pool3.close().await;
    Ok(())
}
