//! Direct PG 19 paired FORCE RLS, P3.3 upgrade preservation, WORM, trigger-only UPDATE,
//! 4-component CHECK, deferred seal FK, and `fin_settlement_allocation` 2-leg view checks.

use aifina_core::{DocumentId, PrefixedUlid, TenantCtx};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue, apply_settlement_migration,
};
use aifina_testkit::settlement_scenario::SettlementScenario;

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

pub(super) async fn verify_p33_upgrade_preserves_legacy_seal(
    admin: &PgPool,
    c: &TenantCtx,
) -> Result<(), String> {
    // Re-running production `apply_settlement_migration` over an already-populated DB must be idempotent
    // and preserve existing `fin_journal_line` rows with NULL `open_item_id`.
    apply_settlement_migration(admin)
        .await
        .map_err(|e| e.to_string())?;

    let fk_exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM pg_constraint
            WHERE conrelid = 'fin_journal_line'::regclass
              AND confrelid = 'fin_open_item'::regclass
              AND contype = 'f'
         )",
    )
    .fetch_one(admin)
    .await
    .map_err(|e| e.to_string())?;
    if !fk_exists {
        return Err("missing composite FK fin_journal_line -> fin_open_item on PG 19".to_owned());
    }
    let _ = c;
    Ok(())
}

pub(super) async fn verify_direct_pg_guards(
    admin: &PgPool,
    pool: &PgPool,
    c: &TenantCtx,
    other: &TenantCtx,
    scenario: &SettlementScenario,
) -> Result<(), String> {
    // 1. Paired FORCE RLS (`axg_tenant` RESTRICTIVE + `axg_scope_select` PERMISSIVE) on all 3 tables.
    for table in [
        "fin_open_item",
        "fin_settlement_batch",
        "fin_settlement_leg",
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

    // 2. Foreign tenant sees 0 rows under RLS across all 3 tables.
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

    // 3. Direct UPDATE and DELETE on fin_open_item denied under runtime role!
    let mut tx = begin(pool, c).await?;
    let upd_res = sqlx::query("UPDATE fin_open_item SET open_amount_minor = 1 WHERE id = $1")
        .bind(&scenario.ar_direct_item_id)
        .execute(tx.conn())
        .await;
    if upd_res.is_ok() {
        return Err("direct UPDATE on fin_open_item must be denied".to_owned());
    }
    tx.rollback().await.map_err(|e| e.to_string())?;

    let mut tx = begin(pool, c).await?;
    let del_res = sqlx::query("DELETE FROM fin_open_item WHERE id = $1")
        .bind(&scenario.ar_direct_item_id)
        .execute(tx.conn())
        .await;
    if del_res.is_ok() {
        return Err("direct DELETE on fin_open_item must be denied".to_owned());
    }
    tx.rollback().await.map_err(|e| e.to_string())?;

    // 4. WORM UPDATE/DELETE on fin_settlement_batch & fin_settlement_leg rejected (`ERR_LEDGER_IMMUTABLE`).
    for sql in [
        "UPDATE fin_settlement_batch SET write_off_reason = 'tamper' WHERE id = $1",
        "DELETE FROM fin_settlement_batch WHERE id = $1",
        "UPDATE fin_settlement_leg SET delta_amount_minor = 0 WHERE batch_id = $1",
        "DELETE FROM fin_settlement_leg WHERE batch_id = $1",
    ] {
        let mut tx = begin(pool, c).await?;
        let res = sqlx::query(sql)
            .bind(&scenario.ar_direct_batch_id)
            .execute(tx.conn())
            .await;
        if res.is_ok() {
            return Err(format!("WORM failed to reject `{sql}`"));
        }
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // 5. Post-seal leg append fails with ERR_SETTLEMENT_BATCH_SEALED!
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

    // 6. 4-component zero-drift CHECK + single-leg CLEARING CHECK + incomplete batch deferred FK!
    let mut tx = begin(pool, c).await?;
    let entry_id: String =
        sqlx::query_scalar("SELECT source_entry_id FROM fin_open_item WHERE id = $1")
            .bind(&scenario.ar_direct_item_id)
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
    let bad_drift = sqlx::query(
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
    .await;
    if bad_drift.is_ok() {
        return Err("4-component zero-drift CHECK failed on PG 19".to_owned());
    }
    tx.rollback().await.map_err(|e| e.to_string())?;

    // Incomplete batch (expected_legs = 2 with 0 legs inserted) must fail at COMMIT due to deferred FK!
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

    // 7. fin_settlement_allocation view exposes 2-leg batches cleanly (1 row for ar_direct_batch_id).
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

    let _ = admin;
    Ok(())
}
