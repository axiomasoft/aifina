//! Direct PG 19 paired FORCE RLS, TRUE P3.3 upgrade preservation, rollback receipt audit,
//! WORM, trigger-only UPDATE, 4-component CHECK, deferred seal FK, and 2-leg view checks.

use aifina_core::{DocumentId, PrefixedUlid, TenantCtx};
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    apply_journal_migration, apply_settlement_migration,
};
use aifina_testkit::{
    TestPg19,
    journal_history::{RECOVERED, history, predecessor_schema},
    settlement_scenario::SettlementScenario,
};
use sqlx::AssertSqlSafe;

async fn begin<'a>(pool: &'a PgPool, c: &TenantCtx) -> Result<TenantTx<'a>, String> {
    TenantTx::begin(
        pool,
        TenantTxPrologue::write(
            TenantPrologueCtx::from_verified_tenant_ctx(c, 1, false).map_err(|e| e.to_string())?,
        ),
    )
    .await
    .map_err(|e| e.to_string())
}

const LINE_SNAPSHOT_SQL: &str = "
    SELECT concat_ws('|', id, org_id, entry_id, book_code, line_no, account_version_id, side,
                     amount_minor, base_amount_minor, nu_amount_minor, qty_micro, currency,
                     COALESCE(open_item_id, '<NULL>'))
    FROM fin_journal_line ORDER BY id COLLATE \"C\" ASC";

const SEAL_SNAPSHOT_SQL: &str = "
    SELECT concat_ws('|', org_id, entry_id, sealed_at, sealed_by)
    FROM fin_entry_seal ORDER BY entry_id COLLATE \"C\" ASC";

pub(super) async fn verify_p33_upgrade_preserves_legacy_seal(
    pg: &TestPg19,
    admin: &PgPool,
) -> Result<(), String> {
    // 1. Provision an isolated TRUE P3.3 database on the shared PG19 container (NO P3.4 tables).
    let up_db = "settlement_p33_upgrade";
    sqlx::raw_sql(AssertSqlSafe(format!("DROP DATABASE IF EXISTS {up_db}")))
        .execute(admin)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(format!("CREATE DATABASE {up_db}")))
        .execute(admin)
        .await
        .map_err(|e| e.to_string())?;
    let up = PgPool::connect(&pg.dsn(up_db, "postgres", "metadata_admin"))
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(include_str!(
        "../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"
    ))
    .execute(&up)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned()))
        .execute(&up)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(predecessor_schema(true)?))
        .execute(&up)
        .await
        .map_err(|e| e.to_string())?;
    for ddl in [
        aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
        aifina_store_pg::DATA_PLANE_P27_PARTNER_TX2_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&up)
            .await
            .map_err(|e| e.to_string())?;
    }
    aifina_store_pg::adapters::coa::apply_coa_dimensions_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    let mut tx = up.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(history(false)))
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    apply_journal_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    // 2. Verify P3.4 table absent before upgrade and capture pre-upgrade line & seal snapshots!
    let pre_open_item: Option<String> =
        sqlx::query_scalar("SELECT to_regclass('public.fin_open_item')::text")
            .fetch_one(&up)
            .await
            .map_err(|e| e.to_string())?;
    if pre_open_item.is_some() {
        return Err("P3.3 predecessor DB unexpectedly already contains fin_open_item".to_owned());
    }
    let pre_recovered: i64 = sqlx::query_scalar(RECOVERED)
        .fetch_one(&up)
        .await
        .map_err(|e| e.to_string())?;
    if pre_recovered != 1 {
        return Err(format!(
            "expected RECOVERED=1 before upgrade, got {pre_recovered}"
        ));
    }
    let pre_lines: Vec<String> = sqlx::query_scalar(LINE_SNAPSHOT_SQL)
        .fetch_all(&up)
        .await
        .map_err(|e| e.to_string())?;
    let pre_seals: Vec<String> = sqlx::query_scalar(SEAL_SNAPSHOT_SQL)
        .fetch_all(&up)
        .await
        .map_err(|e| e.to_string())?;
    if pre_lines.len() != 2 || pre_seals.len() != 1 {
        return Err(format!(
            "unexpected pre-upgrade row counts: lines={}, seals={}",
            pre_lines.len(),
            pre_seals.len()
        ));
    }

    // 3. Apply production `apply_settlement_migration` twice (upgrade + idempotency).
    apply_settlement_migration(&up)
        .await
        .map_err(|e| e.to_string())?;
    apply_settlement_migration(&up)
        .await
        .map_err(|e| e.to_string())?;

    // 4. Verify exact line & seal preservation, composite FK, and RECOVERED == 1!
    let post_lines: Vec<String> = sqlx::query_scalar(LINE_SNAPSHOT_SQL)
        .fetch_all(&up)
        .await
        .map_err(|e| e.to_string())?;
    let post_seals: Vec<String> = sqlx::query_scalar(SEAL_SNAPSHOT_SQL)
        .fetch_all(&up)
        .await
        .map_err(|e| e.to_string())?;
    if pre_lines != post_lines {
        return Err(format!(
            "P3.3 fin_journal_line mutated during upgrade: before={pre_lines:?} after={post_lines:?}"
        ));
    }
    if pre_seals != post_seals {
        return Err(format!(
            "P3.3 fin_entry_seal mutated during upgrade: before={pre_seals:?} after={post_seals:?}"
        ));
    }
    let post_recovered: i64 = sqlx::query_scalar(RECOVERED)
        .fetch_one(&up)
        .await
        .map_err(|e| e.to_string())?;
    if post_recovered != 1 {
        return Err(format!(
            "expected RECOVERED=1 after upgrade, got {post_recovered}"
        ));
    }
    let fk_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM pg_constraint
            WHERE conrelid = 'fin_journal_line'::regclass
              AND confrelid = 'fin_open_item'::regclass
              AND contype = 'f'
         )",
    )
    .fetch_one(&up)
    .await
    .map_err(|e| e.to_string())?;
    if !fk_exists {
        return Err("missing composite FK fin_journal_line -> fin_open_item on PG 19".to_owned());
    }
    up.close().await;
    Ok(())
}

pub(super) async fn verify_direct_pg_guards(
    admin: &PgPool,
    pool: &PgPool,
    c: &TenantCtx,
    other: &TenantCtx,
    scenario: &SettlementScenario,
) -> Result<(), String> {
    // 1. Paired FORCE RLS (`axg_tenant` RESTRICTIVE + `axg_scope_select` PERMISSIVE) on all 4 tables.
    for table in [
        "fin_open_item",
        "fin_settlement_batch",
        "fin_settlement_leg",
        "fin_settlement_account_role",
    ] {
        let paired: bool = sqlx::query_scalar(
            "SELECT c.relrowsecurity
                AND c.relforcerowsecurity
                AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND polname='axg_tenant' AND NOT polpermissive)
                AND EXISTS(SELECT 1 FROM pg_policy WHERE polrelid=c.oid AND polname='axg_scope_select' AND polpermissive)
             FROM pg_class c WHERE c.oid = to_regclass($1)",
        )
        .bind(table)
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())?;
        if !paired {
            return Err(format!("missing paired FORCE RLS on {table}"));
        }
    }

    // 2. Foreign tenant sees 0 rows under RLS across all 4 tables.
    let mut foreign_tx = begin(pool, other).await?;
    for (table, sql) in [
        ("fin_open_item", "SELECT COUNT(*) FROM fin_open_item"),
        (
            "fin_settlement_batch",
            "SELECT COUNT(*) FROM fin_settlement_batch",
        ),
        (
            "fin_settlement_leg",
            "SELECT COUNT(*) FROM fin_settlement_leg",
        ),
        (
            "fin_settlement_account_role",
            "SELECT COUNT(*) FROM fin_settlement_account_role",
        ),
    ] {
        let cnt: i64 = sqlx::query_scalar(sql)
            .fetch_one(foreign_tx.conn())
            .await
            .map_err(|e| e.to_string())?;
        if cnt != 0 {
            return Err(format!(
                "RLS leak on {table}: foreign tenant saw {cnt} rows"
            ));
        }
    }
    foreign_tx.rollback().await.map_err(|e| e.to_string())?;

    // 3. Direct rollback audit: failed 200k payment left 0 receipts & 0 outbox rows; 100k retry left 1 each.
    let count_sql = async |sql: &str| -> Result<i64, String> {
        sqlx::query_scalar(AssertSqlSafe(sql.to_owned()))
            .bind(c.org_id.as_str())
            .fetch_one(admin)
            .await
            .map_err(|e| e.to_string())
    };
    let bad_r = count_sql("SELECT COUNT(*) FROM cmd_receipt WHERE org_id = $1 AND idempotency_key = 'metadata-contract-rb-audit-no-receipt'").await?;
    let ok_r = count_sql("SELECT COUNT(*) FROM cmd_receipt WHERE org_id = $1 AND idempotency_key = 'metadata-contract-rb-after-first-leg'").await?;
    let bad_o = count_sql("SELECT COUNT(*) FROM sys_outbox WHERE org_id = $1 AND topic = 'settlement.payment.post' AND payload_jcs LIKE '%\"occurredOn\":\"2026-04-01\"%' AND payload_jcs LIKE '%\"minor\":\"200000\"%'").await?;
    let ok_o = count_sql("SELECT COUNT(*) FROM sys_outbox WHERE org_id = $1 AND topic = 'settlement.payment.post' AND payload_jcs LIKE '%\"occurredOn\":\"2026-04-01\"%' AND payload_jcs LIKE '%\"minor\":\"100000\"%'").await?;
    if bad_r != 0 || ok_r != 1 || bad_o != 0 || ok_o != 1 {
        return Err(format!(
            "rollback receipt/outbox mismatch: bad_r={bad_r} ok_r={ok_r} bad_o={bad_o} ok_o={ok_o}"
        ));
    }

    // 4. Direct UPDATE and DELETE on fin_open_item denied under runtime role!
    let mut tx = begin(pool, c).await?;
    if sqlx::query("UPDATE fin_open_item SET open_amount_minor = 1 WHERE id = $1")
        .bind(&scenario.ar_direct_item_id)
        .execute(tx.conn())
        .await
        .is_ok()
    {
        return Err("direct UPDATE on fin_open_item must be denied".to_owned());
    }
    tx.rollback().await.map_err(|e| e.to_string())?;

    let mut tx = begin(pool, c).await?;
    if sqlx::query("DELETE FROM fin_open_item WHERE id = $1")
        .bind(&scenario.ar_direct_item_id)
        .execute(tx.conn())
        .await
        .is_ok()
    {
        return Err("direct DELETE on fin_open_item must be denied".to_owned());
    }
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 5. WORM UPDATE/DELETE on fin_settlement_batch & fin_settlement_leg rejected (`ERR_LEDGER_IMMUTABLE`).
    for sql in [
        "UPDATE fin_settlement_batch SET write_off_reason = 'tamper' WHERE id = $1",
        "DELETE FROM fin_settlement_batch WHERE id = $1",
        "UPDATE fin_settlement_leg SET delta_amount_minor = 0 WHERE batch_id = $1",
        "DELETE FROM fin_settlement_leg WHERE batch_id = $1",
    ] {
        let mut tx = begin(pool, c).await?;
        if sqlx::query(sql)
            .bind(&scenario.ar_direct_batch_id)
            .execute(tx.conn())
            .await
            .is_ok()
        {
            return Err(format!("WORM failed to reject `{sql}`"));
        }
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // 6. Post-seal leg append fails with ERR_SETTLEMENT_BATCH_SEALED!
    let mut tx = begin(pool, c).await?;
    let post_seal = sqlx::query(
        "INSERT INTO fin_settlement_leg (id, org_id, batch_id, leg_no, open_item_id, leg_role, delta_amount_minor, delta_bu_base_minor, delta_nu_base_minor, delta_vat_minor, created_at)
         VALUES ($1, $2, $3, 99, $4, 'DEBIT_OBLIGATION', -1, -1, -1, 0, 1000)",
    )
    .bind(PrefixedUlid::generate("slg").map_err(|e| e.to_string())?.as_str())
    .bind(c.org_id.as_str())
    .bind(&scenario.ar_direct_batch_id)
    .bind(&scenario.ar_direct_item_id)
    .execute(tx.conn())
    .await;
    let err_msg = post_seal
        .err()
        .ok_or("post-seal append must fail")?
        .to_string();
    if !err_msg.contains("ERR_SETTLEMENT_BATCH_SEALED") {
        return Err(format!(
            "expected ERR_SETTLEMENT_BATCH_SEALED, got `{err_msg}`"
        ));
    }
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 7. 4-component zero-drift CHECK + incomplete batch deferred FK!
    let mut tx = begin(pool, c).await?;
    let entry_id: String =
        sqlx::query_scalar("SELECT source_entry_id FROM fin_open_item WHERE id = $1")
            .bind(&scenario.ar_direct_item_id)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
    if sqlx::query(
        "INSERT INTO fin_open_item (id, org_id, book_code, item_kind, party_id, contract_id, source_document_id, source_entry_id, economic_date, currency, fx_settlement_mode, orig_amount_minor, open_amount_minor, orig_bu_base_minor, open_bu_base_minor, orig_nu_base_minor, open_nu_base_minor, orig_vat_minor, open_vat_minor, status, created_at, updated_at)
         VALUES ($1, $2, 'RSBU', 'AR_ADVANCE', $3, $4, $5, $6, '2026-03-01', 'RUB', 'NONE', 1000, 0, 1000, 0, 1000, 0, 100, 1, 'CLEARED', 1000, 1000)",
    )
    .bind(PrefixedUlid::generate("oit").map_err(|e| e.to_string())?.as_str())
    .bind(c.org_id.as_str())
    .bind(&scenario.rc_party)
    .bind(&scenario.rc_contract)
    .bind(DocumentId::generate().as_str())
    .bind(&entry_id)
    .execute(tx.conn())
    .await
    .is_ok()
    {
        return Err("4-component zero-drift CHECK failed on PG 19".to_owned());
    }
    tx.rollback().await.map_err(|e| e.to_string())?;

    let mut tx = begin(pool, c).await?;
    sqlx::query(
        "INSERT INTO fin_settlement_batch (id, org_id, book_code, batch_kind, allocation_mode, expected_legs, clearing_entry_id, created_at)
         VALUES ($1, $2, 'RSBU', 'CLEARING', 'clearing_entry', 2, $3, 1000)",
    )
    .bind(PrefixedUlid::generate("sbt").map_err(|e| e.to_string())?.as_str())
    .bind(c.org_id.as_str())
    .bind(&entry_id)
    .execute(tx.conn())
    .await
    .map_err(|e| e.to_string())?;
    if tx.commit().await.is_ok() {
        return Err("incomplete settlement batch without seal must fail at COMMIT".to_owned());
    }

    // 8. fin_settlement_allocation view exposes 2-leg batches cleanly (1 row for ar_direct_batch_id).
    let mut tx = begin(pool, c).await?;
    let view_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM fin_settlement_allocation WHERE id = $1")
            .bind(&scenario.ar_direct_batch_id)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
    tx.rollback().await.map_err(|e| e.to_string())?;
    if view_cnt != 1 {
        return Err(format!(
            "expected 1 row in fin_settlement_allocation for 2-leg batch, got {view_cnt}"
        ));
    }
    Ok(())
}
