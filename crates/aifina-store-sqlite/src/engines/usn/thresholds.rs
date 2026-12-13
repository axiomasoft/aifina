//! Net historical income takes precedence only for units with a configured opening.
use super::*;
use crate::engines::vat::codec::mk_money;
use aifina_core::{BusinessDate, Money};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CashWindow<'a> {
    filing_unit_id: &'a str,
    window_key: &'a str,
    rule_id: &'a str,
    gross: Money,
    tx_count: i64,
    status: &'static str,
    vat_mode: Option<&'a str>,
}

pub(super) async fn historical(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    date: BusinessDate,
) -> Result<String> {
    let rows = db
        .rows(
            include_str!("sql/threshold_history.sql"),
            vec![
                ctx.org_id.as_str().into(),
                ctx.tenant_id.as_str().into(),
                date.to_string().into(),
            ],
        )
        .await?;
    let mut scoped = BTreeMap::new();
    for row in &rows {
        let key = (
            field(row, "filing_unit_id")?,
            field(row, "window_key")?,
            field(row, "rule_id")?,
        );
        scoped.insert(key, row);
    }
    aifina_tax::adapters::thresholds::project(db, ctx, date, |unit, window, rule| {
        let Some(&row) = scoped.get(&(unit, window, rule)) else {
            return Ok(None);
        };
        cash_window(row)
    })
    .await
}

fn cash_window(row: &Row) -> Result<Option<CashWindow<'_>>> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Config {
        opening_income: Option<Money>,
    }
    let config: Config = parse(field(row, "config")?)?;
    let Some(opening) = config.opening_income else {
        return Ok(None);
    };
    let minor = row
        .get("gross")
        .map_or(Ok(opening.minor), |s| s.parse().map_err(invalid))?;
    let gross = mk_money(minor, field(row, "reporting_currency")?)?;
    if opening.currency != gross.currency {
        return Err(invalid(
            "opening income currency differs from reporting currency",
        ));
    }
    Ok(Some(CashWindow {
        filing_unit_id: field(row, "filing_unit_id")?,
        window_key: field(row, "window_key")?,
        rule_id: field(row, "rule_id")?,
        gross,
        tx_count: number(row, "count")?,
        status: if minor > number(row, "threshold")? {
            "BREACHED"
        } else {
            "BELOW"
        },
        vat_mode: row
            .get("vat_mode")
            .map(String::as_str)
            .or_else(|| mode(row.get("code")?)),
    }))
}
