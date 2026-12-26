//! Guard regression tests for trace corruption, completeness, unlinked confidence, and E10.
use super::super::*;
use super::{
    FakeCockpitTx, NoopRules, e6_snapshot_row, e7_series, e7_snapshot_row, money_json, owner_ctx,
    snap_row,
};
use serde_json::json;

#[tokio::test]
async fn l08a_blocks_corrupted_trace_incomplete_sources_and_unlinked_confidence()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = owner_ctx(true, "*", 1);

    // Corrupted trace: 28 Dec outflow deleted while header/series stay unchanged.
    let bad_trace = json!([
        {"day": "2026-12-26", "sourceId": "pay_01", "reason": "payment_request", "contribution": {"p10": money_json(-44_000_000), "p50": money_json(-44_000_000), "p90": money_json(-44_000_000)}},
        {"day": "2026-12-29", "sourceId": "doc_01", "reason": "ar_collection", "contribution": {"p10": money_json(23_000_000), "p50": money_json(23_000_000), "p90": money_json(23_000_000)}},
    ]);
    let bad_snap = snap_row(
        "s7",
        42_000_000,
        -12_000_000,
        "2026-12-26",
        e7_series()?,
        bad_trace,
    )?;
    let mut bad_db = FakeCockpitTx::healthy(vec![bad_snap]);
    let (corrupted, ev_bad) = load_verified_with_evidence(
        &mut bad_db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "includeComparison": false})
            .to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert!(corrupted.drilldown_link().is_none());
    assert!(corrupted.liquidity.is_none());
    assert!(!ev_bad.trace_reconciled && !ev_bad.drilldown_allowed);
    assert!(matches!(
        corrupted.provenance,
        SnapshotProvenance::VersionUnavailable {
            reason_code: "aifina.treasury.series_trace_mismatch",
            ..
        }
    ));

    // Incomplete source (STALE) blocks confirmed snapshot link.
    let mut stale_db = FakeCockpitTx::healthy(vec![e7_snapshot_row()?]);
    stale_db.bank_status = "STALE";
    let (stale, ev_stale) = load_verified_with_evidence(
        &mut stale_db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "includeComparison": false})
            .to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert!(stale.drilldown_link().is_none());
    assert!(stale.liquidity.is_none());
    assert!(!ev_stale.completeness_confident && !ev_stale.drilldown_allowed);
    assert!(matches!(
        stale.provenance,
        SnapshotProvenance::VersionUnavailable {
            reason_code: "aifina.treasury.source_incomplete",
            ..
        }
    ));

    // Live unlinked on empty DB: no liquidity, no link, no confident conclusion.
    let mut empty_db = FakeCockpitTx::healthy(vec![]);
    empty_db.include_bank_cash = false;
    let (empty, ev_empty) = load_verified_with_evidence(
        &mut empty_db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "includeComparison": false}).to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert!(empty.drilldown_link().is_none());
    assert!(empty.liquidity.is_none());
    assert!(!ev_empty.confident_conclusion_allowed && !ev_empty.drilldown_allowed);

    // Live unlinked with confirmed data: preliminary wording only, never confident sufficiency claim.
    let mut live_db = FakeCockpitTx::healthy(vec![e6_snapshot_row()?]);
    let (live, ev_live) = load_verified_with_evidence(
        &mut live_db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "includeComparison": false}).to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert!(live.drilldown_link().is_none());
    assert!(!ev_live.confident_conclusion_allowed && !ev_live.drilldown_allowed);
    let live_narrative = &live
        .liquidity
        .as_ref()
        .ok_or("live liquidity")?
        .narrative_ru;
    assert!(live_narrative.contains("без подтверждённой версии"));
    assert!(!live_narrative.contains("не опускается ниже нуля"));

    // Policy epoch drift denied before SQL.
    let changed_epoch = owner_ctx(true, "*", 2);
    let mut epoch_db = FakeCockpitTx::healthy(vec![e7_snapshot_row()?]);
    let epoch_err = load_verified(
        &mut epoch_db,
        &changed_epoch,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "expectedPolicyEpoch": 1}).to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await
    .err()
    .ok_or("expected 403 on policy epoch drift")?;
    assert_eq!(epoch_err.status, 403);
    assert_eq!(epoch_db.queried, 0);
    Ok(())
}

#[tokio::test]
async fn e10_five_signals_comparison_eur_isolation_and_restricted_role()
-> Result<(), Box<dyn std::error::Error>> {
    let ctx = owner_ctx(true, "*", 1);
    let mut db = FakeCockpitTx::healthy(vec![e7_snapshot_row()?]);

    // 1. All 5 RUB signals populated on verified s7, -65 000 RUB delta on free_cash only.
    let (data, ev) = load_verified_with_evidence(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "includeComparison": true})
            .to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    let liq = data.liquidity.as_ref().ok_or("expected liquidity")?;
    assert_eq!(liq.free_cash.minor, 42_000_000);
    assert_eq!(liq.tax_reserve.minor, 0);
    assert_eq!(liq.forecast_minimum.minor, -12_000_000);
    assert_eq!(
        data.profit_mtd,
        Some(WireMoney::new(15_000_000, CurrencyCode::RUB))
    );
    assert_eq!(
        data.overdue_receivables,
        Some(WireMoney::new(0, CurrencyCode::RUB))
    );
    assert!(ev.excluded_currencies.is_empty());
    match &data.comparison {
        ComparisonState::Available {
            prior_as_of_day,
            free_cash_delta,
            ..
        } => {
            assert_eq!(*prior_as_of_day, BusinessDate::new(2026, 12, 14)?);
            assert_eq!(
                free_cash_delta.delta,
                WireMoney::new(-6_500_000, CurrencyCode::RUB)
            );
        }
        _ => return Err("expected available prior comparison".into()),
    }

    // 2. Adding an unmapped EUR account keeps EUR excluded (never summed) and withholds confident conclusion.
    db.include_eur_account = true;
    let (with_eur, ev_eur) = load_verified_with_evidence(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "includeComparison": true})
            .to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert_eq!(ev_eur.excluded_currencies, vec!["EUR".to_owned()]);
    assert!(!ev_eur.completeness_confident && !ev_eur.drilldown_allowed);
    assert!(with_eur.liquidity.is_none() && with_eur.drilldown_link().is_none());
    let legacy_eur = load(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "confirmation": false}).to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert_eq!(legacy_eur.liquidity.free_cash.minor, 42_000_000);
    db.include_eur_account = false;

    // 3. Prior period failure keeps all current signals intact with Unavailable comparison.
    db.fail_prior_query = true;
    let no_prior = load_verified(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "includeComparison": true})
            .to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await?;
    assert!(no_prior.liquidity.is_some());
    assert!(no_prior.profit_mtd.is_some());
    assert!(matches!(
        no_prior.comparison,
        ComparisonState::Unavailable {
            reason: "prior_period_unavailable"
        }
    ));

    // 3. Explicit EUR request against RUB org rejected with 422.
    let eur_err = load_verified(
        &mut db,
        &ctx,
        &json!({"asOfDay": "2026-12-21", "snapshotId": "s7", "currency": "EUR"}).to_string(),
        "gl_51",
        &NoopRules,
        "SELECT 0 AS profit",
        "SELECT 1 WHERE 0",
    )
    .await
    .err()
    .ok_or("expected EUR mismatch rejection")?;
    assert_eq!(eur_err.status, 422);

    // 4. Direct helper guards + restricted roles denied 403 before SQL.
    let d21 = BusinessDate::new(2026, 12, 21)?;
    let d14 = BusinessDate::new(2026, 12, 14)?;
    assert_eq!(
        compute_metric_delta(
            d21,
            d14,
            WireMoney::new(42_000_000, CurrencyCode::RUB),
            WireMoney::new(100_000, CurrencyCode::EUR),
        )
        .err()
        .ok_or("expected fx err")?
        .status,
        422
    );
    let mut restricted_db = FakeCockpitTx::healthy(vec![e7_snapshot_row()?]);
    for (rctx, extra_scope) in [
        (owner_ctx(false, "*", 1), None),
        (owner_ctx(true, "dir_retail", 1), None),
        (owner_ctx(true, "*", 1), Some("dir_retail")),
    ] {
        let mut payload = json!({"asOfDay": "2026-12-21", "snapshotId": "s7"});
        if let Some(s) = extra_scope {
            payload["expectedScope"] = json!(s);
        }
        assert_eq!(
            load_verified(
                &mut restricted_db,
                &rctx,
                &payload.to_string(),
                "gl_51",
                &NoopRules,
                "SELECT 0 AS profit",
                "SELECT 1 WHERE 0",
            )
            .await
            .err()
            .ok_or("expected 403")?
            .status,
            403
        );
    }
    assert_eq!(restricted_db.queried, 0);
    assert_eq!(db.executed, 0);
    Ok(())
}
