//! Daily bank-to-GL reconciliation scenario tests (empty day, holds, gaps, rollback).
use aifina_core::{
    BusinessDate, CurrencyCode, Money, OrgId, PrefixedUlid, ProblemDetails, WireMoney,
};
use aifina_ports::{
    BankStatementEntryStatus, DualDbSqlTx, RawBankStatementEntry, SqlCell, SqlParam, SqlRow,
};
use aifina_treasury::{
    adapters::sql::statement_balance::{
        BalanceStore, DayReconcileOptions, reconcile, reconcile_assessed, withdraw_completeness,
    },
    dedup::{StatementRow, StatementScope},
    reconciler::{
        ConfirmedPairSnapshot, DailyBalanceReconciler, DayAssessmentInput, ReconciliationStatus,
    },
};
use std::collections::BTreeMap;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

fn rub(minor: i64) -> WireMoney {
    WireMoney::new(minor, CurrencyCode::RUB)
}

fn day(s: &str) -> Result<BusinessDate, Err> {
    Ok(BusinessDate::parse(s)?)
}

#[derive(Default)]
struct RecordingBalanceStore {
    account_id: String,
    gl_balance: i64,
    saved_params: Vec<Vec<SqlParam>>,
}

impl DualDbSqlTx for RecordingBalanceStore {
    fn lock_entity(
        &mut self,
        _org_id: &str,
        _key: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        std::future::ready(Ok(()))
    }

    fn query_rows(
        &mut self,
        sql: &str,
        _args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        let mut row = BTreeMap::new();
        if sql.contains("core_organization") {
            row.insert(
                "settings".to_owned(),
                SqlCell::Text(format!(
                    r#"{{"bankLedgerAccounts":{{"{}":"acc_01J00000000000000000000001"}}}}"#,
                    self.account_id
                )),
            );
        } else if sql.contains("fin_account") {
            row.insert("code".to_owned(), SqlCell::Text("51.1".to_owned()));
        } else if sql.contains("bnk_account") && sql.contains("currency_code") {
            row.insert("currency_code".to_owned(), SqlCell::Text("RUB".to_owned()));
        }
        std::future::ready(Ok(vec![SqlRow(row)]))
    }

    fn execute(
        &mut self,
        _sql: &str,
        args: Vec<SqlParam>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        self.saved_params.push(args);
        std::future::ready(Ok(1))
    }

    fn verify_org(
        &mut self,
        _ctx: &aifina_core::TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        std::future::ready(Ok(()))
    }
}

impl BalanceStore for RecordingBalanceStore {
    fn account_balance(
        &mut self,
        _org: &str,
        _code: &str,
        _currency: CurrencyCode,
        _day: BusinessDate,
    ) -> impl Future<Output = Result<i64, ProblemDetails>> + Send {
        let bal = self.gl_balance;
        std::future::ready(Ok(bal))
    }
}

fn stmt_row(
    org: &OrgId,
    acc: &PrefixedUlid,
    id_seq: u64,
    date: BusinessDate,
    minor: i64,
    status: BankStatementEntryStatus,
) -> Result<StatementRow, Err> {
    Ok(StatementRow {
        scope: StatementScope {
            org: org.clone(),
            account: acc.clone(),
        },
        id: PrefixedUlid::from_parts("pay", 1, 0, id_seq)?,
        entry: RawBankStatementEntry {
            external_entry_id: format!("ext-{id_seq}"),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: Some(format!("sbp-{id_seq}")),
            settled_rail: None,
            status,
            booking_date: date,
            amount: Money::new(minor, CurrencyCode::RUB)?,
            is_credit: false,
            counterparty_name: "Synthetic Party".into(),
            counterparty_inn: "0000000000".into(),
            purpose: "Synthetic op".into(),
            occurrence_seq: 0,
        },
        econ_fp_sha256: "a".repeat(64),
        dedup_slot_key: format!("slot-{id_seq}"),
        expired: false,
        journal_entry_id: None,
    })
}

#[test]
fn z108_empty_day_confirmed_and_missing_pair_retains_previous_date() -> TestResult {
    let d1 = day("2026-12-20")?;
    let d2 = day("2026-12-21")?;
    let empty = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d1,
        pair: Some([rub(42_000_000), rub(42_000_000)]),
        inflow: rub(0),
        outflow: rub(0),
        gl_closing: rub(42_000_000),
        day_complete: true,
        previous_confirmed: None,
        source_version: 1,
    })?;
    assert_eq!(empty.status, ReconciliationStatus::ConfirmedEmptyDay);
    assert_eq!(empty.reason_code, "CONFIRMED_EMPTY_DAY");
    assert!(empty.confident_forecast_allowed);
    assert_eq!(empty.movement_variance, Some(rub(0)));
    assert_eq!(empty.gl_variance, Some(rub(0)));

    let missing = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d2,
        pair: None,
        inflow: rub(0),
        outflow: rub(0),
        gl_closing: rub(42_000_000),
        day_complete: true,
        previous_confirmed: empty.last_confirmed_pair,
        source_version: 2,
    })?;
    assert_eq!(missing.status, ReconciliationStatus::MissingPair);
    assert_eq!(missing.reason_code, "MISSING_BALANCE_PAIR");
    assert!(!missing.confident_forecast_allowed);
    assert_eq!(missing.previous_reconciled_date, Some(d1));
    assert_eq!(missing.last_confirmed_pair, empty.last_confirmed_pair);
    assert!(missing.movement_variance.is_none());
    assert!(missing.gl_variance.is_none());
    Ok(())
}

#[tokio::test]
async fn z115_hold_excluded_from_settled_turnover_and_incomplete_day_stays_open() -> TestResult {
    let org = OrgId::from_parts(1, 0, 1);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 10)?;
    let d1 = day("2026-12-21")?;
    let rows = vec![
        stmt_row(
            &org,
            &acc,
            1,
            d1,
            7_000_000,
            BankStatementEntryStatus::PostedSettled,
        )?,
        stmt_row(
            &org,
            &acc,
            2,
            d1,
            500_000,
            BankStatementEntryStatus::PendingHold,
        )?,
    ];
    let mut store = RecordingBalanceStore {
        account_id: acc.as_str().to_owned(),
        gl_balance: 35_000_000,
        saved_params: Vec::new(),
    };
    reconcile(
        &mut store,
        &org,
        &acc,
        d1,
        &[rub(42_000_000), rub(35_000_000)],
        &rows,
    )
    .await?;
    assert_eq!(store.saved_params.len(), 1);
    let saved = &store.saved_params[0];
    // outflow_minor is arg 7, movement_variance is arg 10, variance is arg 11, status is arg 12.
    assert_eq!(saved[7], SqlParam::Int(7_000_000));
    assert_eq!(saved[10], SqlParam::Int(0));
    assert_eq!(saved[11], SqlParam::Int(0));
    assert_eq!(saved[12], SqlParam::Text("RECONCILED".to_owned()));

    let incomplete = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d1,
        pair: Some([rub(42_000_000), rub(28_000_000)]),
        inflow: rub(0),
        outflow: rub(7_000_000),
        gl_closing: rub(35_000_000),
        day_complete: false,
        previous_confirmed: None,
        source_version: 2,
    })?;
    assert_eq!(incomplete.status, ReconciliationStatus::IncompleteDay);
    assert_eq!(incomplete.reason_code, "INCOMPLETE_DAY");
    assert!(!incomplete.confident_forecast_allowed);
    Ok(())
}

#[test]
fn z120_and_z121_distinct_variances_continuity_gap_stale_replay_and_rollback() -> TestResult {
    let d0 = day("2026-12-20")?;
    let d1 = day("2026-12-21")?;
    let d2 = day("2026-12-22")?;
    let prev = ConfirmedPairSnapshot {
        date: d0,
        opening: rub(42_000_000),
        closing: rub(42_000_000),
        source_version: 1,
    };

    // Z120: GL lags behind bank by 7,000,000 -> movement_var = 0, gl_var = -7,000,000.
    let z120 = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d1,
        pair: Some([rub(42_000_000), rub(28_000_000)]),
        inflow: rub(0),
        outflow: rub(14_000_000),
        gl_closing: rub(35_000_000),
        day_complete: true,
        previous_confirmed: Some(prev),
        source_version: 2,
    })?;
    assert_eq!(z120.status, ReconciliationStatus::GlGap);
    assert_eq!(z120.reason_code, "GL_VARIANCE_NONZERO");
    assert_eq!(z120.movement_variance, Some(rub(0)));
    assert_eq!(z120.gl_variance, Some(rub(-7_000_000)));
    assert!(!z120.confident_forecast_allowed);

    // Z120 fixed after separate accounting check: GL = 28,000,000.
    let z120_fixed = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d1,
        pair: Some([rub(42_000_000), rub(28_000_000)]),
        inflow: rub(0),
        outflow: rub(14_000_000),
        gl_closing: rub(28_000_000),
        day_complete: true,
        previous_confirmed: Some(prev),
        source_version: 3,
    })?;
    assert_eq!(z120_fixed.status, ReconciliationStatus::Reconciled);
    assert_eq!(z120_fixed.movement_variance, Some(rub(0)));
    assert_eq!(z120_fixed.gl_variance, Some(rub(0)));
    assert!(z120_fixed.confident_forecast_allowed);
    assert_eq!(z120_fixed.last_confirmed_version, 3);

    // Z121: bank closing and GL shifted together by +1 -> movement_var = -1, gl_var = 0.
    let z121 = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d1,
        pair: Some([rub(42_000_000), rub(28_000_001)]),
        inflow: rub(0),
        outflow: rub(14_000_000),
        gl_closing: rub(28_000_001),
        day_complete: true,
        previous_confirmed: Some(prev),
        source_version: 2,
    })?;
    assert_eq!(z121.status, ReconciliationStatus::MovementGap);
    assert_eq!(z121.reason_code, "MOVEMENT_VARIANCE_NONZERO");
    assert_eq!(z121.movement_variance, Some(rub(-1)));
    assert_eq!(z121.gl_variance, Some(rub(0)));
    assert!(!z121.confident_forecast_allowed);
    assert_ne!(z120.reason_code, z121.reason_code);

    // Adjacent day continuity gap: prev closing 28,000,000 vs next opening 28,000,005.
    let gap = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d2,
        pair: Some([rub(28_000_005), rub(28_000_005)]),
        inflow: rub(0),
        outflow: rub(0),
        gl_closing: rub(28_000_005),
        day_complete: true,
        previous_confirmed: z120_fixed.last_confirmed_pair,
        source_version: 4,
    })?;
    assert_eq!(gap.status, ReconciliationStatus::ContinuityGap);
    assert_eq!(gap.reason_code, "ADJACENT_DAY_GAP");
    assert!(!gap.confident_forecast_allowed);
    let adj = gap.continuity_gap.expect("continuity gap reported");
    assert_eq!(adj.prev_date, d1);
    assert_eq!(adj.prev_closing, rub(28_000_000));
    assert_eq!(adj.curr_date, d2);
    assert_eq!(adj.curr_opening, rub(28_000_005));

    // Stale replay version must NOT overwrite newer confirmed evidence.
    assert!(!DailyBalanceReconciler::guard_replay_version(
        z120_fixed.last_confirmed_pair.as_ref(),
        2
    ));
    assert!(DailyBalanceReconciler::guard_replay_version(
        z120_fixed.last_confirmed_pair.as_ref(),
        3
    ));

    // Rollback: withdraw completeness confirmation while retaining last verified pair & date.
    let rolled_back = z120_fixed.without_completeness_confirmation();
    assert_eq!(rolled_back.status, ReconciliationStatus::IncompleteDay);
    assert_eq!(rolled_back.reason_code, "COMPLETENESS_UNCONFIRMED");
    assert!(!rolled_back.confident_forecast_allowed);
    assert_eq!(
        rolled_back.last_confirmed_pair,
        z120_fixed.last_confirmed_pair
    );
    assert_eq!(rolled_back.last_confirmed_version, 3);

    // B28-02: assess_day rejects stale source_version replay without overwriting last_confirmed_pair.
    let stale_report = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d1,
        pair: Some([rub(42_000_000), rub(28_000_000)]),
        inflow: rub(0),
        outflow: rub(14_000_000),
        gl_closing: rub(28_000_000),
        day_complete: true,
        previous_confirmed: z120_fixed.last_confirmed_pair,
        source_version: 2,
    })?;
    assert_eq!(stale_report.status, ReconciliationStatus::StaleReplay);
    assert_eq!(stale_report.reason_code, "STALE_REPLAY_IGNORED");
    assert!(!stale_report.confident_forecast_allowed);
    assert_eq!(
        stale_report.last_confirmed_pair,
        z120_fixed.last_confirmed_pair
    );
    assert_eq!(stale_report.last_confirmed_version, 3);

    // B28-03: skipped intermediate date (2026-12-21 -> 2026-12-23, missing 2026-12-22)
    // is classified as ContinuityGap and blocks confident forecast.
    let d3 = day("2026-12-23")?;
    let skipped = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: d3,
        pair: Some([rub(28_000_000), rub(28_000_000)]),
        inflow: rub(0),
        outflow: rub(0),
        gl_closing: rub(28_000_000),
        day_complete: true,
        previous_confirmed: z120_fixed.last_confirmed_pair,
        source_version: 4,
    })?;
    assert_eq!(skipped.status, ReconciliationStatus::ContinuityGap);
    assert_eq!(skipped.reason_code, "DATE_GAP_MISSING_PAIR");
    assert!(!skipped.confident_forecast_allowed);
    assert_eq!(skipped.previous_reconciled_date, Some(d1));
    assert_eq!(skipped.last_confirmed_pair, z120_fixed.last_confirmed_pair);
    Ok(())
}

#[tokio::test]
async fn statement_balance_wires_stale_replay_gap_missing_pair_and_rollback() -> TestResult {
    let org = OrgId::from_parts(1, 0, 1);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 10)?;
    let d1 = day("2026-12-21")?;
    let d3 = day("2026-12-23")?;
    let prev = ConfirmedPairSnapshot {
        date: d1,
        opening: rub(42_000_000),
        closing: rub(28_000_000),
        source_version: 3,
    };

    // 1. Stale replay through statement_balance::reconcile_assessed MUST NOT write to bnk_daily_balance.
    let mut store = RecordingBalanceStore {
        account_id: acc.as_str().to_owned(),
        gl_balance: 28_000_000,
        saved_params: Vec::new(),
    };
    let stale = reconcile_assessed(
        &mut store,
        &org,
        &acc,
        d1,
        Some([rub(42_000_000), rub(28_000_000)]),
        &[],
        DayReconcileOptions {
            day_complete: true,
            previous_confirmed: Some(prev),
            source_version: 2,
        },
    )
    .await?;
    assert_eq!(stale.status, ReconciliationStatus::StaleReplay);
    assert!(!stale.confident_forecast_allowed);
    assert_eq!(stale.last_confirmed_version, 3);
    assert!(
        store.saved_params.is_empty(),
        "stale replay must not overwrite bnk_daily_balance"
    );

    // 2. Missing date (d1 -> d3) with zero local variances MUST NOT write RECONCILED.
    let gap = reconcile_assessed(
        &mut store,
        &org,
        &acc,
        d3,
        Some([rub(28_000_000), rub(28_000_000)]),
        &[],
        DayReconcileOptions {
            day_complete: true,
            previous_confirmed: Some(prev),
            source_version: 4,
        },
    )
    .await?;
    assert_eq!(gap.status, ReconciliationStatus::ContinuityGap);
    assert_eq!(gap.reason_code, "DATE_GAP_MISSING_PAIR");
    assert!(!gap.confident_forecast_allowed);
    assert!(
        store.saved_params.is_empty(),
        "skipped date must not be persisted as RECONCILED"
    );

    // 3. Incomplete day with zero local variances MUST NOT write RECONCILED.
    store.gl_balance = 42_000_000;
    let incomplete = reconcile_assessed(
        &mut store,
        &org,
        &acc,
        d1,
        Some([rub(42_000_000), rub(42_000_000)]),
        &[],
        DayReconcileOptions {
            day_complete: false,
            previous_confirmed: None,
            source_version: 1,
        },
    )
    .await?;
    assert_eq!(incomplete.status, ReconciliationStatus::IncompleteDay);
    assert!(!incomplete.confident_forecast_allowed);
    assert!(
        store.saved_params.is_empty(),
        "incomplete day must not be persisted as RECONCILED"
    );

    // 4. Missing balance pair through statement_balance::reconcile_assessed preserves previous date.
    let missing = reconcile_assessed(
        &mut store,
        &org,
        &acc,
        d3,
        None,
        &[],
        DayReconcileOptions {
            day_complete: true,
            previous_confirmed: Some(prev),
            source_version: 4,
        },
    )
    .await?;
    assert_eq!(missing.status, ReconciliationStatus::MissingPair);
    assert_eq!(missing.previous_reconciled_date, Some(d1));
    assert!(store.saved_params.is_empty());

    // 5. Real GL gap writes GAP_DETECTED with exact variances; withdraw_completeness keeps anchor.
    store.gl_balance = 35_000_000;
    let rows = vec![stmt_row(
        &org,
        &acc,
        10,
        d1,
        14_000_000,
        BankStatementEntryStatus::PostedSettled,
    )?];
    let gl_gap = reconcile_assessed(
        &mut store,
        &org,
        &acc,
        d1,
        Some([rub(42_000_000), rub(28_000_000)]),
        &rows,
        DayReconcileOptions {
            day_complete: true,
            previous_confirmed: Some(prev),
            source_version: 4,
        },
    )
    .await?;
    assert_eq!(gl_gap.status, ReconciliationStatus::GlGap);
    assert_eq!(gl_gap.movement_variance, Some(rub(0)));
    assert_eq!(gl_gap.gl_variance, Some(rub(-7_000_000)));
    assert_eq!(store.saved_params.len(), 1);
    assert_eq!(store.saved_params[0][10], SqlParam::Int(0));
    assert_eq!(store.saved_params[0][11], SqlParam::Int(-7_000_000));
    assert_eq!(
        store.saved_params[0][12],
        SqlParam::Text("GAP_DETECTED".to_owned())
    );
    let withdrawn = withdraw_completeness(&gl_gap);
    assert_eq!(withdrawn.status, ReconciliationStatus::IncompleteDay);
    assert_eq!(withdrawn.reason_code, "COMPLETENESS_UNCONFIRMED");
    assert_eq!(withdrawn.last_confirmed_pair, Some(prev));
    Ok(())
}
