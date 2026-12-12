//! Reconcile the bank's daily closing balance against its dedicated GL account.
use super::helpers::invalid;
use crate::{dedup::StatementRow, reconciler::DailyBalanceReconciler};
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, OrgId, PaymentId, PrefixedUlid, ProblemDetails,
    WireMoney,
};
use aifina_ports::{BankStatementEntryStatus, DualDbSqlTx};
use serde::Deserialize;
use std::collections::BTreeMap;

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
    let [opening, closing] = *balances;
    if opening.currency != closing.currency {
        return Err(invalid("inconsistent bank currencies"));
    }
    let org = org_id.as_str();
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
    let ccy = opening.currency;
    let accounts = db
        .query_rows(
            "SELECT f.code FROM fin_account f JOIN bnk_account b ON b.org_id=f.org_id AND b.currency_code=f.currency WHERE f.org_id=$1 AND f.id=$2 AND f.currency=$3 AND b.id=$4 AND f.book_scope IN ('RSBU','SHARED')",
            vec![org.into(), gl.as_str().into(), ccy.as_str().into(),account.as_str().into()],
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
    let balance = DailyBalanceReconciler::reconcile(
        opening,
        wire(inflow),
        wire(outflow),
        closing,
        wire(gl_minor),
    )
    .map_err(invalid)?;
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
            balance.movement_variance.minor.into(),
            balance.gl_variance.minor.into(),
            balance.status().into(),
        ],
    )
    .await?;
    Ok(())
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
