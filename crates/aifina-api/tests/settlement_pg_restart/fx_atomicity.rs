//! PG 19 FX settlement atomicity (forced failure strictly between BU and NU entry writes)
//! and same-settlement concurrent race from two independent `PgCommandBus` + `PgPool` instances.

use std::sync::Arc;

use aifina_core::TenantCtx;
use aifina_store_pg::PgPool;
use aifina_testkit::{
    TestPg19,
    document_scenario::Call,
    settlement_scenario::fx::{FxScenarioState, fx_pay, fx_policy_call},
};
use serde_json::{Value, json};
use tokio::sync::Barrier;

use super::{command, open, query};

#[derive(Debug, PartialEq, Eq)]
struct PgCounts {
    entries: i64,
    revals: i64,
    batches: i64,
    legs: i64,
    receipts: i64,
    sys_outbox: i64,
    sync_outbox: i64,
}

async fn counts(admin: &PgPool, org_id: &str) -> Result<PgCounts, String> {
    let q = |sql: &'static str| async move {
        sqlx::query_scalar::<_, i64>(sql)
            .bind(org_id)
            .fetch_one(admin)
            .await
            .map_err(|e| e.to_string())
    };
    Ok(PgCounts {
        entries: q("SELECT COUNT(*) FROM public.fin_journal_entry WHERE org_id = $1").await?,
        revals: q("SELECT COUNT(*) FROM public.fin_fx_revaluation WHERE org_id = $1").await?,
        batches: q("SELECT COUNT(*) FROM public.fin_settlement_batch WHERE org_id = $1").await?,
        legs: q("SELECT COUNT(*) FROM public.fin_settlement_leg WHERE org_id = $1").await?,
        receipts: q("SELECT COUNT(*) FROM public.cmd_receipt WHERE org_id = $1").await?,
        sys_outbox: q("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1").await?,
        sync_outbox: q("SELECT COUNT(*) FROM public.sync_outbox WHERE org_id = $1").await?,
    })
}

fn target_pay(fx: &FxScenarioState, idem: &str, day: &str, amt: i64) -> Call {
    let mut call = fx_pay(
        idem,
        "AR",
        &fx.atomicity_party,
        &fx.atomicity_contract,
        &fx.dir,
        &fx.art,
        day,
        amt,
        "USD",
        "MONETARY_SPOT",
        None,
        false,
    );
    call.body["targetInvoiceId"] = Value::String(fx.atomicity_item_id.clone());
    call
}

fn assert_money_eq(v: &Value, minor: &str, ccy: &str) -> Result<(), String> {
    if v["minor"].as_str() != Some(minor) || v["currency"].as_str() != Some(ccy) {
        return Err(format!("expected {minor} {ccy}, got {v}"));
    }
    Ok(())
}

/// Verifies:
/// 1. Forced failure strictly after BU FX entry insert and before NU FX entry insert rolls back
///    100% of DB mutations across full pool restart.
/// 2. Concurrent same-settlement race from two independent `PgCommandBus` + `PgPool` instances
///    (both same-key replay race and distinct-key competing target race) produces an exact-once
///    committed effect verified after pool restart.
pub(super) async fn verify_pg_fx_atomicity_and_race(
    pg: &TestPg19,
    admin: &PgPool,
    c: &TenantCtx,
    other: &TenantCtx,
    fx: &FxScenarioState,
) -> Result<(), String> {
    // Restore OSNO policy so deferred BU/NU split entries are active.
    let (pool, bus, _) = open(pg, &[c, other]).await?;
    command(
        &bus,
        c,
        fx_policy_call("fx-pol-osno-atomicity", "OSNO", false),
    )
    .await?;
    drop(bus);
    pool.close().await;

    // 1. Forced failure strictly between BU and NU FX entry writes -> full rollback after restart!
    let before = counts(admin, c.org_id.as_str()).await?;
    sqlx::raw_sql(
        "CREATE SEQUENCE axioma.test_bu_nu_fault;
         CREATE OR REPLACE FUNCTION axioma.fn_test_fail_between_bu_and_nu()
         RETURNS TRIGGER LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, public, pg_temp AS $$
         BEGIN
             IF NEW.entry_kind = 'fx_revaluation'
                AND NEW.tax_period_nu IS NOT NULL
                AND EXISTS (
                    SELECT 1 FROM public.fin_journal_entry b
                    WHERE b.org_id = NEW.org_id
                      AND b.entry_kind = 'fx_revaluation'
                      AND b.economic_date = NEW.economic_date
                      AND b.tax_period_nu IS NULL
                ) THEN
                 PERFORM nextval('axioma.test_bu_nu_fault');
                 RAISE EXCEPTION 'ERR_INJECTED_BETWEEN_BU_AND_NU' USING ERRCODE = '23514';
             END IF;
             RETURN NEW;
         END;
         $$;
         DROP TRIGGER IF EXISTS trg_test_fail_between_bu_and_nu ON public.fin_journal_entry;
         CREATE TRIGGER trg_test_fail_between_bu_and_nu
             BEFORE INSERT ON public.fin_journal_entry
             FOR EACH ROW EXECUTE FUNCTION axioma.fn_test_fail_between_bu_and_nu();",
    )
    .execute(admin)
    .await
    .map_err(|e| format!("install fault trigger: {e}"))?;

    let (pool, bus, _) = open(pg, &[c, other]).await?;
    let fail_res = command(
        &bus,
        c,
        target_pay(fx, "fx-pg-bu-nu-fail", "2026-04-16", 500_000),
    )
    .await;
    drop(bus);
    pool.close().await;

    // A sequence advance survives rollback, so the exact fault site is observable
    // without requiring the API to disclose PostgreSQL's exception message.
    let fault_fired: bool = sqlx::query_scalar("SELECT is_called FROM axioma.test_bu_nu_fault")
        .fetch_one(admin)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        fault_fired,
        "settlement must reach the injected BU/NU fault"
    );
    sqlx::raw_sql(
        "DROP TRIGGER IF EXISTS trg_test_fail_between_bu_and_nu ON public.fin_journal_entry;
         DROP FUNCTION IF EXISTS axioma.fn_test_fail_between_bu_and_nu();
         DROP SEQUENCE axioma.test_bu_nu_fault;",
    )
    .execute(admin)
    .await
    .map_err(|e| format!("drop fault trigger: {e}"))?;

    let err_msg = fail_res
        .err()
        .ok_or("settlement with injected BU/NU fault must fail")?;
    assert!(err_msg.contains("aifina.ledger.storage_error"), "{err_msg}");
    assert!(!err_msg.contains("ERR_INJECTED_BETWEEN_BU_AND_NU"));

    let after_fail = counts(admin, c.org_id.as_str()).await?;
    if after_fail != before {
        return Err(format!(
            "BU/NU failure left partial rows on PG: before={before:?} after={after_fail:?}"
        ));
    }
    let (pool, _, reads) = open(pg, &[c, other]).await?;
    let item_after_fail = query(
        &reads,
        c,
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id}),
    )
    .await?;
    let row = item_after_fail
        .as_array()
        .and_then(|a| a.first())
        .ok_or("atomicity item after fail")?;
    assert_money_eq(&row["openAmount"], "1000000", "USD")?;
    assert_money_eq(&row["openBuBase"], "95000000", "RUB")?;
    assert_money_eq(&row["openNuBase"], "90000000", "RUB")?;
    assert_money_eq(&row["openVat"], "0", "USD")?;
    drop(reads);
    pool.close().await;

    // 2. Concurrent same-settlement race #1 (same idempotency key from 2 independent instances)!
    let (pool_a, bus_a, _) = open(pg, &[c, other]).await?;
    let (pool_b, bus_b, _) = open(pg, &[c, other]).await?;
    let race_call = target_pay(fx, "fx-pg-race-same-key", "2026-04-16", 500_000);
    let barrier = Arc::new(Barrier::new(2));
    let (res_a, res_b) = tokio::join!(
        {
            let b = barrier.clone();
            let call = race_call.clone();
            async move {
                b.wait().await;
                command(&bus_a, c, call).await
            }
        },
        {
            let b = barrier;
            async move {
                b.wait().await;
                command(&bus_b, c, race_call).await
            }
        }
    );
    pool_a.close().await;
    pool_b.close().await;
    match (&res_a, &res_b) {
        (Ok((id_a, rep_a)), Ok((id_b, rep_b))) => {
            if id_a != id_b || *rep_a == *rep_b {
                return Err(format!(
                    "expected 1 fresh + 1 replay on same-key race, got ({id_a},{rep_a}) vs ({id_b},{rep_b})"
                ));
            }
        }
        (Ok((_, false)), Err(_)) | (Err(_), Ok((_, false))) => {}
        _ => {
            return Err(format!(
                "unexpected same-key PG race outcomes: {res_a:?} / {res_b:?}"
            ));
        }
    }

    let (pool, _, reads) = open(pg, &[c, other]).await?;
    let mid = query(
        &reads,
        c,
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id}),
    )
    .await?;
    let mr = mid.as_array().and_then(|a| a.first()).ok_or("mid item")?;
    assert_money_eq(&mr["openAmount"], "500000", "USD")?;
    assert_money_eq(&mr["openBuBase"], "46000000", "RUB")?;
    assert_money_eq(&mr["openNuBase"], "45000000", "RUB")?;
    let aud_mid = query(
        &reads,
        c,
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id, "evalDate": "2026-04-16"}),
    )
    .await?;
    if aud_mid.as_array().map(Vec::len) != Some(1) {
        return Err(format!(
            "expected 1 2026-04-16 audit row after race, got {aud_mid}"
        ));
    }
    let b_mid = query(
        &reads,
        c,
        "fin.settlement_batches",
        json!({"openItemId": fx.atomicity_item_id}),
    )
    .await?;
    if b_mid.as_array().map(Vec::len) != Some(1) {
        return Err(format!(
            "expected 1 settlement batch after race #1, got {b_mid}"
        ));
    }
    drop(reads);
    pool.close().await;

    // 3. Concurrent same-settlement race #2 (2 distinct keys competing for the remaining 500k USD)!
    let (pool_a, bus_a, _) = open(pg, &[c, other]).await?;
    let (pool_b, bus_b, _) = open(pg, &[c, other]).await?;
    let call_a = target_pay(fx, "fx-pg-race-close-a", "2026-04-20", 500_000);
    let call_b = target_pay(fx, "fx-pg-race-close-b", "2026-04-20", 500_000);
    let barrier = Arc::new(Barrier::new(2));
    let (close_a, close_b) = tokio::join!(
        {
            let b = barrier.clone();
            async move {
                b.wait().await;
                command(&bus_a, c, call_a).await
            }
        },
        {
            let b = barrier;
            async move {
                b.wait().await;
                command(&bus_b, c, call_b).await
            }
        }
    );
    pool_a.close().await;
    pool_b.close().await;
    if close_a.is_ok() == close_b.is_ok() {
        return Err(format!(
            "expected exactly 1 winner on distinct-key closing race, got {close_a:?} / {close_b:?}"
        ));
    }

    let (pool, _, reads) = open(pg, &[c, other]).await?;
    let end = query(
        &reads,
        c,
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id}),
    )
    .await?;
    let er = end.as_array().and_then(|a| a.first()).ok_or("end item")?;
    assert_money_eq(&er["openAmount"], "0", "USD")?;
    assert_money_eq(&er["openBuBase"], "0", "RUB")?;
    assert_money_eq(&er["openNuBase"], "0", "RUB")?;
    assert_money_eq(&er["openVat"], "0", "USD")?;
    let all_aud = query(
        &reads,
        c,
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id}),
    )
    .await?;
    let (mut sum_bu, mut sum_nu) = (0_i64, 0_i64);
    for r in all_aud.as_array().ok_or("all atomicity aud")? {
        sum_bu += r["deltaBu"]["minor"]
            .as_str()
            .ok_or("dbu")?
            .parse::<i64>()
            .map_err(|e| e.to_string())?;
        sum_nu += r["deltaNuRealized"]["minor"]
            .as_str()
            .ok_or("dnu")?
            .parse::<i64>()
            .map_err(|e| e.to_string())?;
    }
    if sum_bu != 2_500_000 || sum_nu != 2_500_000 {
        return Err(format!(
            "atomicity BU/NU mismatch: sum_bu={sum_bu} sum_nu={sum_nu}"
        ));
    }
    let b_end = query(
        &reads,
        c,
        "fin.settlement_batches",
        json!({"openItemId": fx.atomicity_item_id}),
    )
    .await?;
    if b_end.as_array().map(Vec::len) != Some(2) {
        return Err(format!(
            "expected exactly 2 batches total after race #2, got {b_end}"
        ));
    }
    drop(reads);
    pool.close().await;
    Ok(())
}
