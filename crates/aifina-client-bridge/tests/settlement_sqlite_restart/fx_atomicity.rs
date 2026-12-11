//! Encrypted SQLite 3.54+ STRICT FX settlement atomicity (forced failure between BU and NU writes)
//! and same-settlement concurrent race from two concurrent dispatchers verified across restarts.

use std::path::Path;
use std::sync::Arc;

use aifina_client_bridge::api::{
    KeystoreUnlockCredential, dispatch_command, open_local_core, query_metadata, shutdown_graceful,
};
use aifina_core::{OrgId, canonicalize_jcs_string};
use aifina_store_sqlite::rusqlite::params;
use aifina_testkit::{
    document_scenario::Call,
    settlement_scenario::fx::{FxScenarioState, fx_pay, fx_policy_call},
};
use serde_json::{Value, json};
use tokio::sync::Barrier;

use super::envelope;
use super::fx::open_standalone;

#[derive(Debug, PartialEq, Eq)]
struct SqliteCounts {
    entries: i64,
    revals: i64,
    batches: i64,
    legs: i64,
    receipts: i64,
    outbox: i64,
}

fn counts(store_dir: &Path, org_id: &str, password: &str) -> Result<SqliteCounts, String> {
    let conn = open_standalone(store_dir, password)?;
    let q = |sql: &str| -> Result<i64, String> {
        conn.query_row(sql, params![org_id], |r| r.get(0))
            .map_err(|e| e.to_string())
    };
    Ok(SqliteCounts {
        entries: q("SELECT COUNT(*) FROM fin_journal_entry WHERE org_id = ?1")?,
        revals: q("SELECT COUNT(*) FROM fin_fx_revaluation WHERE org_id = ?1")?,
        batches: q("SELECT COUNT(*) FROM fin_settlement_batch WHERE org_id = ?1")?,
        legs: q("SELECT COUNT(*) FROM fin_settlement_leg WHERE org_id = ?1")?,
        receipts: q("SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id = ?1")?,
        outbox: q("SELECT COUNT(*) FROM sync_outbox WHERE org_id = ?1")?,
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

macro_rules! open_core {
    ($dir_s:expr, $org:expr, $password:expr, $seal:expr) => {
        open_local_core(
            $dir_s.to_owned(),
            $org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password($password.to_owned(), false),
            $seal.to_owned(),
        )
        .await
        .map_err(|e| e.to_string())
    };
}

macro_rules! run_call {
    ($core:expr, $org:expr, $call:expr) => {
        async {
            let r = dispatch_command(&$core, envelope($org, $call)?)
                .await
                .map_err(|e| e.to_string())?;
            Ok::<(String, bool), String>((r.aggregate_id, r.idempotency_replayed))
        }
        .await
    };
}

macro_rules! run_query {
    ($core:expr, $key:expr, $v:expr) => {
        async {
            let raw = query_metadata(
                &$core,
                $key.to_owned(),
                canonicalize_jcs_string(&$v).map_err(|e| e.to_string())?,
            )
            .await
            .map_err(|e| e.to_string())?;
            serde_json::from_str::<Value>(&raw).map_err(|e| e.to_string())
        }
        .await
    };
}

fn assert_money_eq(v: &Value, minor: &str, ccy: &str) -> Result<(), String> {
    if v["minor"].as_str() != Some(minor) || v["currency"].as_str() != Some(ccy) {
        return Err(format!("expected {minor} {ccy}, got {v}"));
    }
    Ok(())
}

/// Verifies on encrypted standalone SQLite:
/// 1. Forced failure strictly after BU FX entry write and before NU FX entry write rolls back all
///    effects across full close/reopen.
/// 2. Concurrent same-settlement races (same idempotency key + competing distinct keys) commit
///    strictly once across full close/reopen.
pub(super) async fn verify_sqlite_fx_atomicity_and_race(
    store_dir: &Path,
    org: &OrgId,
    password: &str,
    seal: &str,
    fx: &FxScenarioState,
) -> Result<(), String> {
    let dir_s = store_dir.to_string_lossy().into_owned();

    // Restore OSNO policy so deferred BU/NU split entries are active.
    let core = open_core!(&dir_s, org, password, seal)?;
    run_call!(
        core,
        org,
        fx_policy_call("fx-pol-osno-atomicity", "OSNO", false)
    )?;
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);

    // 1. Forced failure strictly between BU and NU entry writes -> full rollback after restart!
    let before = counts(store_dir, org.as_str(), password)?;
    {
        let conn = open_standalone(store_dir, password)?;
        conn.execute_batch(
            "CREATE TRIGGER trg_test_fail_between_bu_and_nu
             BEFORE INSERT ON fin_journal_entry
             FOR EACH ROW
             WHEN NEW.entry_kind = 'fx_revaluation'
               AND NEW.tax_period_nu IS NOT NULL
               AND EXISTS (
                   SELECT 1 FROM fin_journal_entry b
                   WHERE b.org_id = NEW.org_id
                     AND b.entry_kind = 'fx_revaluation'
                     AND b.economic_date = NEW.economic_date
                     AND b.tax_period_nu IS NULL
               )
             BEGIN
                 SELECT RAISE(ABORT, 'ERR_INJECTED_BETWEEN_BU_AND_NU');
             END;",
        )
        .map_err(|e| format!("install sqlite fault trigger: {e}"))?;
    }

    let core = open_core!(&dir_s, org, password, seal)?;
    let fail_res = run_call!(
        core,
        org,
        target_pay(fx, "fx-sq-bu-nu-fail-key", "2026-04-16", 500_000)
    );
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);

    {
        let conn = open_standalone(store_dir, password)?;
        conn.execute_batch("DROP TRIGGER IF EXISTS trg_test_fail_between_bu_and_nu;")
            .map_err(|e| format!("drop sqlite fault trigger: {e}"))?;
    }
    let err_msg = fail_res
        .err()
        .ok_or("SQLite settlement with injected BU/NU fault must fail")?;
    if !err_msg.contains("ERR_INJECTED_BETWEEN_BU_AND_NU") {
        return Err(format!(
            "expected ERR_INJECTED_BETWEEN_BU_AND_NU, got `{err_msg}`"
        ));
    }
    let after_fail = counts(store_dir, org.as_str(), password)?;
    if after_fail != before {
        return Err(format!(
            "BU/NU failure left partial rows on SQLite: before={before:?} after={after_fail:?}"
        ));
    }

    // Reopen fresh instance and verify open item is untouched.
    let core = Arc::new(open_core!(&dir_s, org, password, seal)?);
    let item_af = run_query!(
        *core,
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id})
    )?;
    let r = item_af
        .as_array()
        .and_then(|a| a.first())
        .ok_or("item af")?;
    assert_money_eq(&r["openAmount"], "1000000", "USD")?;
    assert_money_eq(&r["openBuBase"], "95000000", "RUB")?;
    assert_money_eq(&r["openNuBase"], "90000000", "RUB")?;
    assert_money_eq(&r["openVat"], "0", "USD")?;

    // Also verify single-writer lock rejects a competing second LocalCoreEngine handle on same DB.
    if open_core!(&dir_s, org, password, seal).is_ok() {
        return Err(
            "second concurrent LocalCoreEngine open on same standalone DB must fail".into(),
        );
    }

    // 2. Concurrent same-settlement race #1 (same idempotency key from 2 concurrent callers)!
    let race_call = target_pay(fx, "fx-sq-race-same-key", "2026-04-16", 500_000);
    let barrier = Arc::new(Barrier::new(2));
    let (res_a, res_b) = tokio::join!(
        {
            let b = barrier.clone();
            let c_ref = Arc::clone(&core);
            let call = race_call.clone();
            async move {
                b.wait().await;
                run_call!(*c_ref, org, call)
            }
        },
        {
            let b = barrier;
            let c_ref = Arc::clone(&core);
            async move {
                b.wait().await;
                run_call!(*c_ref, org, race_call)
            }
        }
    );
    let (id_a, rep_a) = res_a?;
    let (id_b, rep_b) = res_b?;
    if id_a != id_b || rep_a == rep_b {
        return Err(format!(
            "expected 1 fresh + 1 replay on SQLite same-key race, got ({id_a},{rep_a}) vs ({id_b},{rep_b})"
        ));
    }
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);

    // Reopen fresh instance and verify exactly-once partial settlement effect.
    let core = Arc::new(open_core!(&dir_s, org, password, seal)?);
    let mid = run_query!(
        *core,
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id})
    )?;
    let mr = mid.as_array().and_then(|a| a.first()).ok_or("mid item")?;
    assert_money_eq(&mr["openAmount"], "500000", "USD")?;
    assert_money_eq(&mr["openBuBase"], "46000000", "RUB")?;
    assert_money_eq(&mr["openNuBase"], "45000000", "RUB")?;
    let aud_mid = run_query!(
        *core,
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id, "evalDate": "2026-04-16"})
    )?;
    if aud_mid.as_array().map(Vec::len) != Some(1) {
        return Err(format!(
            "expected 1 2026-04-16 audit row on SQLite, got {aud_mid}"
        ));
    }

    // 3. Concurrent same-settlement race #2 (2 distinct keys competing for remaining 500k USD)!
    let call_a = target_pay(fx, "fx-sq-race-close-a", "2026-04-20", 500_000);
    let call_b = target_pay(fx, "fx-sq-race-close-b", "2026-04-20", 500_000);
    let barrier = Arc::new(Barrier::new(2));
    let (close_a, close_b) = tokio::join!(
        {
            let b = barrier.clone();
            let c_ref = Arc::clone(&core);
            async move {
                b.wait().await;
                run_call!(*c_ref, org, call_a)
            }
        },
        {
            let b = barrier;
            let c_ref = Arc::clone(&core);
            async move {
                b.wait().await;
                run_call!(*c_ref, org, call_b)
            }
        }
    );
    if close_a.is_ok() == close_b.is_ok() {
        return Err(format!(
            "expected exactly 1 winner on SQLite closing race, got {close_a:?} / {close_b:?}"
        ));
    }
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    drop(core);

    // Final reopen & verify exact-once closing, 0 residual, and sum_bu == sum_nu!
    let core = open_core!(&dir_s, org, password, seal)?;
    let end = run_query!(
        core,
        "fin.open_items",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id})
    )?;
    let er = end.as_array().and_then(|a| a.first()).ok_or("end item")?;
    assert_money_eq(&er["openAmount"], "0", "USD")?;
    assert_money_eq(&er["openBuBase"], "0", "RUB")?;
    assert_money_eq(&er["openNuBase"], "0", "RUB")?;
    assert_money_eq(&er["openVat"], "0", "USD")?;
    let all_aud = run_query!(
        core,
        "fin.fx_revaluations",
        json!({"bookCode": "RSBU", "openItemId": fx.atomicity_item_id})
    )?;
    let (mut sum_bu, mut sum_nu) = (0_i64, 0_i64);
    for r in all_aud.as_array().ok_or("all sq aud")? {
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
            "SQLite atomicity BU/NU mismatch: sum_bu={sum_bu} sum_nu={sum_nu}"
        ));
    }
    let b_end = run_query!(
        core,
        "fin.settlement_batches",
        json!({"openItemId": fx.atomicity_item_id})
    )?;
    if b_end.as_array().map(Vec::len) != Some(2) {
        return Err(format!(
            "expected 2 batches on SQLite after race #2, got {b_end}"
        ));
    }
    shutdown_graceful(&core, 5000)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}
