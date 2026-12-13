//! Effective threshold state at a business date, using committed and reversing events.
use super::storage::{Row, amount, field, missing};
use crate::ports::{TaxStorePort, contracts::AsOf};
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TenantCtx};
use serde::Serialize;

pub use crate::ports::contracts::ThresholdEvaluation;
/// Reconstruct balances at the date from immutable facts and return the configured threshold decision.
pub async fn evaluate(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
) -> Result<Vec<ThresholdEvaluation>, ProblemDetails> {
    windows(db, ctx, date).await?.iter().map(accrual).collect()
}

/// Decode the same strict filter for ordinary and projected windows.
pub fn as_of(filters: &str) -> Result<BusinessDate, ProblemDetails> {
    Ok(serde_json::from_str::<AsOf>(filters)
        .map_err(missing)?
        .as_of_date)
}

async fn windows(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
) -> Result<Vec<Row>, ProblemDetails> {
    db.rows(
        include_str!("../../sql/thresholds.sql"),
        vec![
            ctx.org_id.as_str().into(),
            ctx.tenant_id.as_str().into(),
            date.to_string().into(),
        ],
    )
    .await
}

/// Select a specialized historical balance before narrowing an accrual total to Money.
/// Unmatched (including legacy) windows retain the standard decision and wire shape.
pub async fn project<T: Serialize>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
    projection: impl Fn(&str, &str, &str) -> Result<Option<T>, ProblemDetails>,
) -> Result<String, ProblemDetails> {
    #[derive(Serialize)]
    #[serde(untagged)]
    enum Balance<T> {
        Projected(T),
        Accrual(ThresholdEvaluation),
    }
    let rows = windows(db, ctx, date).await?;
    let mut result = Vec::with_capacity(rows.len());
    for row in &rows {
        result.push(
            match projection(
                field(row, "filing_unit_id")?,
                field(row, "window_key")?,
                field(row, "rule_id")?,
            )? {
                Some(balance) => Balance::Projected(balance),
                None => Balance::Accrual(accrual(row)?),
            },
        );
    }
    aifina_core::canonicalize_jcs_string(&result).map_err(missing)
}

fn accrual(r: &Row) -> Result<ThresholdEvaluation, ProblemDetails> {
    let gross = amount(r, "gross")?;
    let threshold = amount(r, "threshold")?;
    let count = amount(r, "count")?;
    let breached = gross >= threshold
        || r.get("limit_count")
            .map(|s| s.parse::<i64>())
            .transpose()
            .map_err(missing)?
            .is_some_and(|v| count >= v);
    let status = if field(r, "status")? == "REGISTERED" {
        "REGISTERED"
    } else if breached {
        "BREACHED"
    } else if i128::from(gross) * 10 >= i128::from(threshold) * 9 {
        "WARNING"
    } else {
        "BELOW"
    };
    Ok(ThresholdEvaluation {
        window_key: field(r, "window_key")?.into(),
        filing_unit_id: field(r, "filing_unit_id")?.into(),
        rule_id: field(r, "rule_id")?.into(),
        gross: Money::new(
            gross,
            CurrencyCode::parse(field(r, "reporting_currency")?).map_err(missing)?,
        )
        .map_err(missing)?,
        tx_count: count,
        status: status.into(),
    })
}

#[test]
fn accrual_respects_registration_count_and_amount_bounds() -> Result<(), ProblemDetails> {
    let mut row = Row::from([
        ("window_key".into(), "2026".into()),
        ("filing_unit_id".into(), "unit".into()),
        ("rule_id".into(), "rule".into()),
        ("reporting_currency".into(), "USD".into()),
        ("threshold".into(), "100".into()),
        ("status".into(), "BELOW".into()),
        ("count".into(), "2".into()),
        ("gross".into(), "90".into()),
    ]);
    assert_eq!(accrual(&row)?.status, "WARNING");
    row.insert("limit_count".into(), "2".into());
    assert_eq!(accrual(&row)?.status, "BREACHED");
    row.insert("status".into(), "REGISTERED".into());
    assert_eq!(accrual(&row)?.status, "REGISTERED");
    row.insert("gross".into(), "1000000000000000".into());
    assert!(matches!(accrual(&row), Err(e) if e.status == 422));
    Ok(())
}
