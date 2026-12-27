//! Reconcile the bank's daily closing balance against its dedicated GL account.
use super::helpers::invalid;
use crate::{
    dedup::StatementRow,
    reconciler::{
        ConfirmedPairSnapshot, DailyBalanceReconciler, DailyReconciliationReport,
        DayAssessmentInput, ReconciliationStatus,
    },
};
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, OrgId, PaymentId, PrefixedUlid, ProblemDetails,
    WireMoney,
};
use aifina_ports::{BankStatementEntryStatus, DualDbSqlTx};
use serde::Deserialize;
use std::collections::BTreeMap;

/// Controls completeness, replay version guard, and predecessor context for reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DayReconcileOptions {
    /// `true` only when all settled movements for the day are confirmed present.
    pub day_complete: bool,
    /// Optional explicit predecessor snapshot carrying its persisted source version.
    pub previous_confirmed: Option<ConfirmedPairSnapshot>,
    /// Monotonic version of the incoming statement evidence.
    pub source_version: u64,
}

impl Default for DayReconcileOptions {
    fn default() -> Self {
        Self {
            day_complete: true,
            previous_confirmed: None,
            source_version: 1,
        }
    }
}

/// Transaction-bound balance lookup for daily bank-to-GL reconciliation.
pub trait BalanceStore: DualDbSqlTx {
    /// Read the statutory account's signed balance through `day`.
    fn account_balance(
        &mut self,
        org: &str,
        code: &str,
        currency: CurrencyCode,
        day: BusinessDate,
    ) -> impl Future<Output = Result<i64, ProblemDetails>> + Send;
}

/// Reconcile a day's bank statement opening/closing balances against the mapped GL account.
pub async fn reconcile(
    db: &mut impl BalanceStore,
    org_id: &OrgId,
    account: &PrefixedUlid,
    day: BusinessDate,
    balances: &[WireMoney; 2],
    rows: &[StatementRow],
) -> Result<(), ProblemDetails> {
    reconcile_assessed(
        db,
        org_id,
        account,
        day,
        Some(*balances),
        rows,
        DayReconcileOptions::default(),
    )
    .await
    .map(|_| ())
}

async fn load_previous_confirmed(
    db: &mut impl DualDbSqlTx,
    org: &str,
    account: &str,
    ccy: CurrencyCode,
    day: BusinessDate,
) -> Result<Option<ConfirmedPairSnapshot>, ProblemDetails> {
    let prev_rows = db
        .query_rows(
            "SELECT balance_date, CAST(opening_minor AS TEXT) AS opening, CAST(closing_minor AS TEXT) AS closing \
             FROM bnk_daily_balance \
             WHERE org_id=$1 AND account_id=$2 AND currency_code=$3 AND status='RECONCILED' AND balance_date < $4 \
             ORDER BY balance_date DESC LIMIT 1",
            vec![
                org.into(),
                account.into(),
                ccy.as_str().into(),
                day.to_string().into(),
            ],
        )
        .await?;
    Ok(prev_rows.first().and_then(|r| {
        let date = BusinessDate::parse(&r.os("balance_date").ok()??).ok()?;
        let opening = r.os("opening").ok()??.parse::<i64>().ok()?;
        let closing = r.os("closing").ok()??.parse::<i64>().ok()?;
        Some(ConfirmedPairSnapshot {
            date,
            opening: WireMoney::new(opening, ccy),
            closing: WireMoney::new(closing, ccy),
            source_version: 0,
        })
    }))
}

/// Reconcile a day via `DailyBalanceReconciler::assess_day`, enforcing replay and gap guards.
///
/// Stale replays never overwrite `bnk_daily_balance`, and incomplete or gapped days with zero
/// arithmetic variance are never persisted with status `'RECONCILED'`.
pub async fn reconcile_assessed(
    db: &mut impl BalanceStore,
    org_id: &OrgId,
    account: &PrefixedUlid,
    day: BusinessDate,
    balances: Option<[WireMoney; 2]>,
    rows: &[StatementRow],
    options: DayReconcileOptions,
) -> Result<DailyReconciliationReport, ProblemDetails> {
    let org = org_id.as_str();
    let ccy = match balances {
        Some([opening, closing]) => {
            if opening.currency != closing.currency {
                return Err(invalid("inconsistent bank currencies"));
            }
            opening.currency
        }
        None => {
            let acct_rows = db
                .query_rows(
                    "SELECT currency_code FROM bnk_account WHERE org_id=$1 AND id=$2",
                    vec![org.into(), account.as_str().into()],
                )
                .await?;
            acct_rows
                .first()
                .and_then(|r| r.os("currency_code").ok().flatten())
                .ok_or_else(|| invalid("missing bank account currency"))?
                .parse()
                .map_err(invalid)?
        }
    };
    let settings = db
        .query_rows(
            "SELECT CAST(settings AS TEXT) AS settings FROM core_organization WHERE id=$1",
            vec![org.into()],
        )
        .await?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Settings {
        bank_ledger_accounts: BTreeMap<String, PrefixedUlid>,
    }
    let settings: Settings = serde_json::from_str(
        settings
            .first()
            .and_then(|r| r.os("settings").ok().flatten())
            .as_deref()
            .ok_or_else(|| invalid("organization settings"))?,
    )
    .map_err(invalid)?;
    let gl = settings
        .bank_ledger_accounts
        .get(account.as_str())
        .ok_or_else(|| invalid("missing bank ledger mapping"))?;
    if settings
        .bank_ledger_accounts
        .values()
        .filter(|other| *other == gl)
        .count()
        != 1
    {
        return Err(invalid("shared bank ledger mapping"));
    }
    let accounts = db
        .query_rows(
            "SELECT f.code FROM fin_account f JOIN bnk_account b ON b.org_id=f.org_id AND b.currency_code=f.currency WHERE f.org_id=$1 AND f.id=$2 AND f.currency=$3 AND b.id=$4 AND f.book_scope IN ('RSBU','SHARED')",
            vec![org.into(), gl.as_str().into(), ccy.as_str().into(), account.as_str().into()],
        )
        .await?;
    let code = accounts
        .first()
        .and_then(|r| r.os("code").ok().flatten())
        .ok_or_else(|| invalid("unavailable bank ledger account"))?;
    let gl_minor = db.account_balance(org, &code, ccy, day).await?;
    let mut inflow = 0_i64;
    let mut outflow = 0_i64;
    for row in rows.iter().filter(|r| {
        &r.scope.org == org_id
            && &r.scope.account == account
            && r.entry.booking_date == day
            && r.entry.status == BankStatementEntryStatus::PostedSettled
    }) {
        let sum = if row.entry.is_credit {
            &mut inflow
        } else {
            &mut outflow
        };
        *sum = sum
            .checked_add(
                WireMoney::from(row.entry.amount)
                    .minor_in(ccy)
                    .map_err(invalid)?,
            )
            .ok_or_else(|| invalid("bank movement overflow"))?;
    }
    let wire = |n| WireMoney::new(n, ccy);
    let previous_confirmed = match options.previous_confirmed {
        Some(prev) => Some(prev),
        None => load_previous_confirmed(db, org, account.as_str(), ccy, day).await?,
    };
    let report = DailyBalanceReconciler::assess_day(DayAssessmentInput {
        date: day,
        pair: balances,
        inflow: wire(inflow),
        outflow: wire(outflow),
        gl_closing: wire(gl_minor),
        day_complete: options.day_complete,
        previous_confirmed,
        source_version: options.source_version,
    })
    .map_err(invalid)?;
    if report.status == ReconciliationStatus::StaleReplay {
        return Ok(report);
    }
    if let (Some([opening, closing]), Some(mv), Some(gv)) =
        (balances, report.movement_variance, report.gl_variance)
    {
        let db_status = if report.confident_forecast_allowed {
            Some("RECONCILED")
        } else if mv.minor != 0 || gv.minor != 0 {
            Some("GAP_DETECTED")
        } else {
            None
        };
        if let Some(status) = db_status {
            db.execute(
                "INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status)
                 VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT(org_id,account_id,balance_date,currency_code) DO UPDATE SET opening_minor=excluded.opening_minor,inflow_minor=excluded.inflow_minor,outflow_minor=excluded.outflow_minor,closing_minor=excluded.closing_minor,gl_closing_minor=excluded.gl_closing_minor,movement_variance_minor=excluded.movement_variance_minor,variance_minor=excluded.variance_minor,status=excluded.status",
                vec![
                    org.into(),
                    PaymentId::generate().as_str().into(),
                    account.as_str().into(),
                    day.to_string().into(),
                    ccy.as_str().into(),
                    opening.minor.into(),
                    inflow.into(),
                    outflow.into(),
                    closing.minor.into(),
                    gl_minor.into(),
                    mv.minor.into(),
                    gv.minor.into(),
                    status.into(),
                ],
            )
            .await?;
        }
    }
    Ok(report)
}

/// Withdraw completeness confirmation for `report` while retaining the last verified pair.
#[must_use]
pub fn withdraw_completeness(report: &DailyReconciliationReport) -> DailyReconciliationReport {
    report.without_completeness_confirmation()
}

/// Load persisted daily opening and closing balances for `period`.
pub async fn stored(
    db: &mut impl DualDbSqlTx,
    org_id: &OrgId,
    account: &PrefixedUlid,
    period: DateRange,
) -> Result<Vec<(BusinessDate, [WireMoney; 2])>, ProblemDetails> {
    let rows = db
        .query_rows(
            "SELECT balance_date,currency_code,CAST(opening_minor AS TEXT) AS opening,CAST(closing_minor AS TEXT) AS closing
             FROM bnk_daily_balance WHERE org_id=$1 AND account_id=$2 AND balance_date BETWEEN $3 AND $4 ORDER BY balance_date",
            vec![
                org_id.as_str().into(),
                account.as_str().into(),
                period.start().to_string().into(),
                period.end().to_string().into(),
            ],
        )
        .await?;
    rows.into_iter()
        .map(|r| {
            let ccy = r.text("currency_code")?.parse().map_err(invalid)?;
            let money = |s: &str| {
                r.text(s)?
                    .parse()
                    .map(|n| WireMoney::new(n, ccy))
                    .map_err(invalid)
            };
            Ok((
                BusinessDate::parse(r.text("balance_date")?).map_err(invalid)?,
                [money("opening")?, money("closing")?],
            ))
        })
        .collect()
}
