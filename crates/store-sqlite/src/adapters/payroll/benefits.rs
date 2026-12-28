//! Project the latest payroll reserve revision per employment into the statutory close.
use super::{
    adjustment::{Result, amount, bind, invalid},
    *,
};
use aifina_core::{Money, WireMoney};
use aifina_ledger::{
    domain::{
        month_close::{
            inputs::{BalanceNature, DeferredTaxObjectInput, Pbu18Origin, VacationReserveInput},
            stages_tax::combine_rates,
        },
        periods::statutory_policy::PinnedMonthClosePolicy,
    },
    ports::month_close::LoadedCloseBundle,
};
use aifina_tax::ports::TaxStorePort;

/// Merge confirmed reserve valuations into Stage 1C and Stage 9.
pub async fn load_reserves(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    period: &str,
    bundle: &mut LoadedCloseBundle,
    policy: &PinnedMonthClosePolicy,
) -> Result<()> {
    aifina_tax::adapters::dispatch::verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    if !ctx.read_sensitive || ctx.visible_direction_ids != "*" {
        let settings = db
            .rows(
                "SELECT value FROM org_setting WHERE org_id=$1 AND key='payroll.engine_mode'",
                bind![org],
            )
            .await?;
        if let Some(setting) = settings.first() {
            let mode: Value = serde_json::from_str(&setting["value"]).map_err(invalid)?;
            if mode["mode"] == "ZUP_FULL" {
                return Err(ProblemDetails::from_code(
                    "aifina.authz.access_denied",
                    "Closing payroll reserves requires all payroll directions",
                )
                .with_status(403));
            }
        }
        return Ok(());
    }
    let rows = db.rows("SELECT s.employment_id,s.source_id,s.currency,
        CAST(s.target_bu_minor AS TEXT) AS bu, CAST(s.target_nu_minor AS TEXT) AS nu,
        CAST(s.current_bu_minor AS TEXT) AS current_bu, CAST(s.current_nu_minor AS TEXT) AS current_nu,
        (SELECT CAST(d.closing_td_minor AS TEXT) FROM tax_deferred_item_snap d
          JOIN fin_month_close_run r ON r.id=d.close_run_id AND r.org_id=d.org_id
          WHERE d.org_id=s.org_id AND d.object_ulid=s.employment_id AND d.object_kind='PROVISION_96'
            AND r.book_code='RSBU' AND r.status='SUCCEEDED' AND r.posting_period<s.period_month
          ORDER BY r.posting_period DESC,r.completed_at DESC LIMIT 1) AS opening
        FROM pay_vacation_reserve_9601_snap s WHERE s.org_id=$1 AND s.period_month=$2
          AND NOT EXISTS (SELECT 1 FROM pay_vacation_reserve_9601_snap n WHERE n.org_id=s.org_id
            AND n.employment_id=s.employment_id AND n.period_month=s.period_month AND n.revision>s.revision)
        ORDER BY s.employment_id", bind![org,period]).await?;
    if rows.is_empty() {
        return Ok(());
    }
    let currency = bundle.functional_currency;
    let rate = combine_rates(policy.profit_tax_fb_rate, policy.profit_tax_rb_rate)?;
    let mut totals = [0i128; 4];
    for r in rows {
        if r["currency"] != currency.as_str() {
            return Err(invalid("reserve currency differs from ledger"));
        }
        let amounts = [
            amount(&r, "bu")?,
            amount(&r, "nu")?,
            amount(&r, "current_bu")?,
            amount(&r, "current_nu")?,
        ];
        for (total, value) in totals.iter_mut().zip(amounts) {
            Money::new(value, currency).map_err(invalid)?;
            *total = total
                .checked_add(i128::from(value))
                .ok_or_else(|| invalid("reserve overflow"))?;
        }
        let id = PrefixedUlid::parse(&r["employment_id"]).map_err(invalid)?;
        let items = &mut bundle.stage_data.deferred_tax_objects;
        items.retain(|i| !(i.object_kind == "PROVISION_96" && i.object_ulid == id));
        if !policy.special_tax_regime {
            items.push(DeferredTaxObjectInput {
                pbu18_category: "LIABILITY_PROVISION_96".into(),
                pbu18_origin: Pbu18Origin::Pnl99,
                object_kind: "PROVISION_96".into(),
                balance_nature: BalanceNature::Liability,
                object_ulid: id,
                carrying_bu_minor: WireMoney::new(amounts[0], currency),
                carrying_nu_minor: WireMoney::new(amounts[1], currency),
                opening_td_minor: WireMoney::new(
                    r.get("opening")
                        .map(|v| v.parse())
                        .transpose()
                        .map_err(invalid)?
                        .unwrap_or(0),
                    currency,
                ),
                rate,
                prior_rate: None,
                source_document_id: Some(PrefixedUlid::parse(&r["source_id"]).map_err(invalid)?),
            });
        }
    }
    let money = |v| {
        Money::new(i64::try_from(v).map_err(invalid)?, currency)
            .map(WireMoney::from)
            .map_err(invalid)
    };
    bundle.stage_data.vacation_reserve = Some(VacationReserveInput {
        target_bu_minor: money(totals[0])?,
        target_nu_minor: money(totals[1])?,
        current_bu_minor: money(totals[2])?,
        current_nu_minor: money(totals[3])?,
    });
    Ok(())
}

#[cfg(test)]
use crate as store;
#[cfg(test)]
mod fixture;
#[cfg(test)]
mod smoke;
