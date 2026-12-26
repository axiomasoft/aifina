//! Real encrypted SQLite3MC end-to-end checks for L08c cockpit adapter through `tax::query` / `cockpit::read`.
use super::*;
use aifina_treasury::adapters::sql::forecast::cockpit::{
    DAY_COMPOSITION_VIEW, VIEW as COCKPIT_VIEW,
};

const D14: &str = "2026-12-14";
const D21: &str = "2026-12-21";
const BANK_IGK: &str = "bnk_01J00000000000000000000002";
const BANK_EUR: &str = "bnk_01J00000000000000000000003";
const GL_CASH: &str = "acc_01J00000000000000000000051";

fn money_obj(minor: i64) -> Value {
    json!({"minor": minor.to_string(), "currency": "RUB"})
}

fn build_series_and_trace(opening: i64, flows: &[(i32, &str, i64)]) -> Test<(String, String)> {
    let start = BusinessDate::parse(D21)?;
    let mut series = Vec::with_capacity(30);
    let mut trace = vec![json!({
        "sourceId": BANK,
        "reason": "operating_cash",
        "day": D21,
        "contribution": {"p10": money_obj(opening), "p50": money_obj(opening), "p90": money_obj(opening)}
    })];
    let mut running = opening;
    for offset in 1..=30 {
        let day = start.checked_add_days(offset)?;
        for &(flow_off, reason, delta) in flows {
            if flow_off == offset {
                running += delta;
                trace.push(json!({
                    "sourceId": source("pay", offset as u64)?,
                    "reason": reason,
                    "day": day.to_string(),
                    "contribution": {"p10": money_obj(delta), "p50": money_obj(delta), "p90": money_obj(delta)}
                }));
            }
        }
        let m = money_obj(running);
        series.push(json!({"day": day.to_string(), "p10": m, "p50": m, "p90": m}));
    }
    Ok((
        canonicalize_jcs_string(&series)?,
        canonicalize_jcs_string(&trace)?,
    ))
}

fn insert_snapshot(
    f: &Fixture,
    id: &str,
    opening: i64,
    min_p50: i64,
    first_gap_day: &str,
    narrative: &str,
    flows: &[(i32, &str, i64)],
) -> Test {
    let (series_jcs, trace_jcs) = build_series_and_trace(opening, flows)?;
    f.db()?.execute(
        "INSERT INTO trs_cash_forecast_snap(
            org_id,id,as_of_day,horizon_days,currency_code,free_cash_b0_minor,ens_upcoming_reserve_minor,
            min_balance_p10_minor,min_balance_p50_minor,min_balance_p90_minor,
            first_gap_p10_day,first_gap_p50_day,first_gap_p90_day,
            daily_series_jcs,narrative_summary_ru,drilldown_trace_jcs,gap_cover_plan_jcs
         ) VALUES(?1,?2,?3,30,'RUB',?4,0,?5,?5,?5,?6,?6,?6,?7,?8,?9,'[]')",
        params![
            f.org(),
            id,
            D21,
            opening,
            min_p50,
            first_gap_day,
            series_jcs,
            narrative,
            trace_jcs
        ],
    )?;
    Ok(())
}

fn seed_cockpit_bank_state(f: &Fixture) -> Test {
    let db = f.db()?;
    let org = f.org();
    // Map both operating account and IGK earmarked account to ledger 51.
    db.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        params![
            org,
            canonicalize_jcs_string(&json!({
                "bankLedgerAccounts": { BANK: GL_CASH, BANK_IGK: GL_CASH }
            }))?
        ],
    )?;
    // Operating bank account: 485k on Dec 14, 470k gross - 50k pending hold = 420k on Dec 21.
    db.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'bank','local')",
        params![org, source("con", 1)?],
    )?;
    db.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
         VALUES(?1,?2,?3,'12345678901234567890','123456789','RUB')",
        params![org, BANK, source("con", 1)?],
    )?;
    db.execute(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
         VALUES(?1,?2,?3,?4,'2026-01-01',?5)",
        params![org, source("imp", 1)?, BANK, "a".repeat(64), D21],
    )?;
    for (n, day, closing) in [(1_u64, D14, 48_500_000_i64), (2, D21, 47_000_000)] {
        db.execute(
            "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
             VALUES(?1,?2,?3,?4,'RUB',?5,0,0,?5,?5,0,0,'RECONCILED')",
            params![org, source("bal", n)?, BANK, day, closing],
        )?;
    }
    db.execute(
        "INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,counterparty_name,counterparty_inn,purpose)
         VALUES(?1,?2,?3,?4,?5,5000000,'RUB',0,0,?6,0,?6,'PENDING_HOLD','vendor','','hold')",
        params![org, source("txn", 1)?, BANK, source("imp", 1)?, D21, "b".repeat(64)],
    )?;
    db.execute(
        "INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
         VALUES(?1,?2,?3,?4,1,?5)",
        params![
            org,
            source("inf", 1)?,
            BANK,
            D14,
            canonicalize_jcs_string(&json!({
                "art76Frozen": money("0"),
                "irreducibleMin": money("0"),
                "fullDebitStop": false
            }))?
        ],
    )?;

    // Real IGK earmarked account (50k RUB = 5_000_000 minor) excluded from free_cash opening.
    db.execute(
        "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref,igk_contract_id)
         VALUES(?1,?2,'bank','local',?3)",
        params![org, source("con", 2)?, source("ctr", 1)?],
    )?;
    db.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
         VALUES(?1,?2,?3,'40702810900000000002','123456789','RUB')",
        params![org, BANK_IGK, source("con", 2)?],
    )?;
    db.execute(
        "INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end)
         VALUES(?1,?2,?3,?4,'2026-01-01',?5)",
        params![org, source("imp", 2)?, BANK_IGK, "c".repeat(64), D21],
    )?;
    for (n, day) in [(3_u64, D14), (4, D21)] {
        db.execute(
            "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
             VALUES(?1,?2,?3,?4,'RUB',5000000,0,0,5000000,5000000,0,0,'RECONCILED')",
            params![org, source("bal", n)?, BANK_IGK, day],
        )?;
    }
    db.execute(
        "INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json)
         VALUES(?1,?2,?3,?4,1,?5)",
        params![
            org,
            source("inf", 2)?,
            BANK_IGK,
            D14,
            canonicalize_jcs_string(&json!({
                "art76Frozen": money("0"),
                "irreducibleMin": money("0"),
                "fullDebitStop": false
            }))?
        ],
    )?;
    Ok(())
}

fn snap_count(db: &Connection) -> Test<i64> {
    Ok(
        db.query_row("SELECT COUNT(*) FROM trs_cash_forecast_snap", [], |r| {
            r.get(0)
        })?,
    )
}

#[tokio::test]
async fn cockpit_read_e10_e21_real_sqlite_guards_and_recovery() -> Test {
    let f = Fixture::new(D21).await?;
    seed_cockpit_bank_state(&f)?;
    let s7_id = source("snp", 7)?;
    let s8_id = source("snp", 8)?;

    // s7 (E7): 26 Dec first gap (-20k), 28 Dec minimum (-120k), 29 Dec +230k inflow.
    // Narrative carries a misleading date ("15 января") to prove it is never parsed.
    insert_snapshot(
        &f,
        &s7_id,
        42_000_000,
        -12_000_000,
        "2026-12-26",
        "Условный текст с неверной датой 15 января.",
        &[
            (5, "supplier_payment", -44_000_000),
            (7, "supplier_payment", -10_000_000),
            (8, "customer_inflow", 23_000_000),
        ],
    )?;
    let initial_snaps = snap_count(f.db()?)?;
    assert_eq!(initial_snaps, 1);

    // 1. Read s7 through real tax::query -> query_in_tx -> bank::query -> cockpit::read.
    let s7_args = json!({
        "profile": "signal_targets.v2",
        "snapshotId": s7_id,
        "asOfDay": D21,
        "expectedScope": "*",
        "expectedPolicyEpoch": 1,
        "expectedPermissionsVersion": "epoch:1",
        "expectedRulesVersion": "RU"
    });
    let s7 = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &s7_args, NOW)?.data;
    let t7 = &s7["bindings"]["forecast_minimum"]["actionTargets"];
    assert_eq!(t7["firstGap"]["snapshotId"], s7_id);
    assert_eq!(t7["firstGap"]["day"], "2026-12-26");
    assert_eq!(t7["firstGap"]["label"], "Показать платежи на 26 декабря");
    assert_eq!(t7["firstGap"]["permissionsVersion"], "epoch:1");
    assert_eq!(t7["minimum"]["snapshotId"], s7_id);
    assert_eq!(t7["minimum"]["day"], "2026-12-28");
    assert_eq!(t7["minimum"]["label"], "Показать платежи на 28 декабря");
    assert_eq!(s7["provenance"]["kind"], "verified_snapshot");
    assert_eq!(s7["provenance"]["viewKey"], DAY_COMPOSITION_VIEW);
    assert_eq!(s7["provenance"]["scenario"], "p50");
    assert_eq!(
        s7["provenance"]["completenessNote"],
        "persisted_snapshot_verified"
    );
    assert_eq!(s7["provenance"]["sourceAsOf"], D21);
    assert_eq!(s7["provenance"]["policyEpoch"], 1);
    assert_eq!(s7["provenance"]["permissionsVersion"], "epoch:1");
    assert_eq!(s7["provenance"]["rulesVersion"], "RU");
    assert_eq!(s7["provenance"]["seriesVerified"], true);
    assert_eq!(s7["provenance"]["traceReconciled"], true);
    assert_eq!(s7["provenance"]["drilldownAllowed"], true);
    // Restricted cash note comes from the real IGK SQLite account (not synthetic).
    assert!(
        s7["bindings"]["narrative"]["text"]
            .as_str()
            .unwrap_or("")
            .contains("Целевые средства госконтрактов — 5000000 RUB"),
        "missing real IGK restricted note: {}",
        s7["bindings"]["narrative"]
    );
    // E10: distinct periods and single-metric -65k delta on free_cash only.
    let free = &s7["bindings"]["free_cash"];
    assert_eq!(free["value"]["minor"], "42000000");
    assert_eq!(free["comparisonState"]["day"], D14);
    assert_eq!(free["comparisonState"]["value"]["minor"], "48500000");
    assert_eq!(free["comparisonState"]["delta"]["minor"], "-6500000");
    assert_eq!(free["period"]["periodFrom"], D21);
    assert_eq!(free["period"]["periodTo"], D21);
    assert_eq!(
        s7["bindings"]["profit_mtd"]["period"]["periodFrom"],
        "2026-12-01"
    );
    assert_eq!(s7["bindings"]["profit_mtd"]["period"]["periodTo"], D21);
    assert_eq!(
        s7["bindings"]["forecast_minimum"]["period"]["periodFrom"],
        D21
    );
    assert_eq!(
        s7["bindings"]["forecast_minimum"]["period"]["periodTo"],
        "2027-01-20"
    );

    // 2. Publish s8 (E6: single 540k outflow on 28 Dec). s7 must still resolve to 26/28 Dec!
    insert_snapshot(
        &f,
        &s8_id,
        42_000_000,
        -12_000_000,
        "2026-12-28",
        "s8 summary",
        &[
            (7, "combined_outflow", -54_000_000),
            (8, "customer_inflow", 23_000_000),
        ],
    )?;
    let s7_again = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &s7_args, NOW)?.data;
    assert_eq!(
        s7_again["bindings"]["forecast_minimum"]["actionTargets"]["firstGap"]["day"],
        "2026-12-26"
    );
    assert_eq!(
        s7_again["bindings"]["forecast_minimum"]["actionTargets"]["minimum"]["day"],
        "2026-12-28"
    );

    let s8_args = json!({
        "profile": "signal_targets.v2",
        "snapshotId": s8_id,
        "asOfDay": D21
    });
    let s8 = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &s8_args, NOW)?.data;
    assert_eq!(
        s8["bindings"]["forecast_minimum"]["actionTargets"]["firstGap"]["day"],
        "2026-12-28"
    );
    assert_eq!(
        s8["bindings"]["forecast_minimum"]["actionTargets"]["minimum"]["day"],
        "2026-12-28"
    );
    assert_eq!(
        s8["bindings"]["forecast_minimum"]["actionTargets"]["firstGap"]["snapshotId"],
        s8_id
    );

    // 3. Requesting an unavailable snapshot version halts with unavailable (zero fallback to s8).
    // (trs_cash_forecast_snap is WORM-immutable, so we never DELETE rows.)
    let missing_id = source("snp", 99)?;
    let missing_args = json!({
        "profile": "signal_targets.v2",
        "snapshotId": missing_id,
        "asOfDay": D21
    });
    let missing = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &missing_args, NOW)?.data;
    assert_eq!(missing["state"], "unavailable");
    assert_eq!(missing["requestedSnapshotId"], missing_id);
    assert_eq!(missing["reasonCode"], "aifina.treasury.forecast_missing");
    assert!(missing["actionTargets"].is_null());
    assert_eq!(missing["provenance"]["drilldownAllowed"], false);

    // 4. Old source (live unlinked, no snapshotId) with new schema -> no drilldown actionTargets.
    let unlinked_args = json!({ "profile": "signal_targets.v2", "asOfDay": D21 });
    let unlinked = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &unlinked_args, NOW)?.data;
    assert_eq!(unlinked["provenance"]["kind"], "live_unlinked");
    assert_eq!(unlinked["provenance"]["drilldownAllowed"], false);
    assert!(
        unlinked["bindings"]["forecast_minimum"]
            .get("actionTargets")
            .is_none()
    );

    // 5. Legacy caller without v2 params -> compatible read-only v1, zero new actionTargets.
    let legacy_raw = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &json!({"asOfDay": D21}), NOW)?.data;
    let legacy_str = serde_json::to_string(&legacy_raw)?;
    assert!(!legacy_str.contains("open_first_gap"));
    assert!(!legacy_str.contains("open_minimum"));
    assert!(!legacy_str.contains("cash.open_due"));
    assert_eq!(
        legacy_raw["bindings"]["free_cash"]["value"]["minor"],
        "42000000"
    );

    // Missing profile with v2 snapshotId never promotes to v2.
    let no_prof = tax::query(
        f.db()?,
        &f.ctx,
        COCKPIT_VIEW,
        &json!({"snapshotId": s8_id, "asOfDay": D21}),
        NOW,
    )?
    .data;
    assert!(!serde_json::to_string(&no_prof)?.contains("actionTargets"));

    // 6. Full refresh on s8 recovers both targets on 28 Dec with no leftover s7/26 Dec.
    let recovered = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &s8_args, NOW)?.data;
    let rec_str = serde_json::to_string(&recovered)?;
    assert!(!rec_str.contains(&s7_id));
    assert!(!rec_str.contains("26 декабря"));
    assert_eq!(
        recovered["bindings"]["forecast_minimum"]["actionTargets"]["firstGap"]["day"],
        "2026-12-28"
    );
    assert_eq!(recovered["provenance"]["permissionsVersion"], "epoch:1");

    // 7. E10: comparison disabled & explicit EUR rejected (422).
    let no_cmp = tax::query(
        f.db()?,
        &f.ctx,
        COCKPIT_VIEW,
        &json!({"profile": "signal_targets.v2", "snapshotId": s8_id, "asOfDay": D21, "includeComparison": false}),
        NOW,
    )?.data;
    assert!(no_cmp["bindings"]["free_cash"].get("comparison").is_none());
    assert_eq!(
        no_cmp["bindings"]["free_cash"]["comparisonState"]["status"],
        "disabled"
    );
    let eur_err = tax::query(
        f.db()?,
        &f.ctx,
        COCKPIT_VIEW,
        &json!({"profile": "signal_targets.v2", "asOfDay": D21, "currency": "EUR"}),
        NOW,
    )
    .expect_err("EUR org mismatch rejected");
    assert_eq!(eur_err.status, 422);

    // 8. Real backend access denials (403) + spoofed permissionsVersion (403) + recovery.
    for denied_ctx in [
        TenantCtx {
            visible_direction_ids: "dir_alpha".into(),
            ..f.ctx.clone()
        },
        TenantCtx {
            visible_direction_ids: "".into(),
            ..f.ctx.clone()
        },
        TenantCtx {
            read_sensitive: false,
            ..f.ctx.clone()
        },
    ] {
        let err = tax::query(f.db()?, &denied_ctx, COCKPIT_VIEW, &s8_args, NOW)
            .expect_err("restricted context must fail 403");
        assert_eq!(err.status, 403);
        assert!(!err.detail.contains("5000000"));
    }
    let spoof = tax::query(
        f.db()?,
        &f.ctx,
        COCKPIT_VIEW,
        &json!({"profile": "signal_targets.v2", "snapshotId": s8_id, "asOfDay": D21, "permissionsVersion": "p7"}),
        NOW,
    ).expect_err("spoofed permissionsVersion denied");
    assert_eq!(spoof.status, 403);

    // 9. Adding an EUR account outside coverage excludes it from RUB (never summed) and blocks drilldown.
    f.db()?.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code)
         VALUES(?1,?2,?3,'40702978900000000003','123456789','EUR')",
        params![f.org(), BANK_EUR, source("con", 1)?],
    )?;
    let with_eur = tax::query(f.db()?, &f.ctx, COCKPIT_VIEW, &s8_args, NOW)?.data;
    assert_eq!(with_eur["state"], "unavailable");
    assert_eq!(with_eur["provenance"]["drilldownAllowed"], false);
    assert_eq!(with_eur["provenance"]["excludedCurrencies"], json!(["EUR"]));
    assert!(!serde_json::to_string(&with_eur)?.contains("42000000"));

    // All reads performed ZERO writes to trs_cash_forecast_snap (only s7 + s8 seeded).
    assert_eq!(snap_count(f.db()?)?, 2);
    f.tx.commit()?;
    Ok(())
}
