//! Effective threshold state at a business date, using committed and reversing events.
use super::storage::{amount, field, missing};
use crate::ports::TaxStorePort;
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TenantCtx};

pub use crate::ports::contracts::ThresholdEvaluation;
/// Reconstruct balances at the date from immutable facts and return the configured threshold decision.
pub async fn evaluate(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
) -> Result<Vec<ThresholdEvaluation>, ProblemDetails> {
    let rows=db.rows("SELECT t.window_key,t.filing_unit_id,t.rule_id,t.status,u.reporting_currency,CAST(t.threshold_minor AS TEXT) AS threshold,CAST(t.threshold_tx_count AS TEXT) AS limit_count,CAST(COALESCE(SUM(CASE WHEN e.event_status='REVERSED' THEN -1 ELSE 1 END * e.reporting_basis_minor),0) AS TEXT) AS gross,CAST(COALESCE(SUM(CASE WHEN e.id IS NULL THEN 0 WHEN e.event_status='REVERSED' THEN -1 ELSE 1 END),0) AS TEXT) AS count FROM tax_threshold_state t JOIN tax_filing_unit u ON u.org_id=t.org_id AND u.id=t.filing_unit_id LEFT JOIN tax_event e ON e.org_id=t.org_id AND e.filing_unit_id=t.filing_unit_id AND e.event_status IN ('COMMITTED','REVERSED') AND e.tax_point_date<=$3 AND e.reporting_period=t.window_key WHERE t.org_id=$1 AND u.tenant_id=$2 AND u.effective_from<=$3 AND (u.effective_to IS NULL OR u.effective_to>$3) GROUP BY t.window_key,t.filing_unit_id,t.rule_id,t.status,u.reporting_currency,t.threshold_minor,t.threshold_tx_count ORDER BY t.filing_unit_id,t.window_key,t.rule_id",vec![ctx.org_id.as_str().into(),ctx.tenant_id.as_str().into(),date.to_string().into()]).await?;
    rows.into_iter()
        .map(|r| {
            let gross = amount(&r, "gross")?;
            let threshold = amount(&r, "threshold")?;
            let count = amount(&r, "count")?;
            let breached = gross >= threshold
                || r.get("limit_count")
                    .map(|s| s.parse::<i64>())
                    .transpose()
                    .map_err(missing)?
                    .is_some_and(|v| count >= v);
            let status = if field(&r, "status")? == "REGISTERED" {
                "REGISTERED"
            } else if breached {
                "BREACHED"
            } else if i128::from(gross) * 10 >= i128::from(threshold) * 9 {
                "WARNING"
            } else {
                "BELOW"
            };
            Ok(ThresholdEvaluation {
                window_key: field(&r, "window_key")?.into(),
                filing_unit_id: field(&r, "filing_unit_id")?.into(),
                rule_id: field(&r, "rule_id")?.into(),
                gross: Money::new(
                    gross,
                    CurrencyCode::parse(field(&r, "reporting_currency")?).map_err(missing)?,
                )
                .map_err(missing)?,
                tx_count: count,
                status: status.into(),
            })
        })
        .collect()
}
