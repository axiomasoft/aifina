//! SQLite 3.54+ STRICT named-column `SemanticQuery` readers for month-close preflight, runs, VAT 170, and PBU 18.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::domain::month_close::period_end_date;
use aifina_ledger::domain::month_close::precheck::PrecheckAuditEngine;
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;
use aifina_ledger::ports::month_close::MonthCloseStageData;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::db_err;

pub(crate) fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    q: MonthCloseQuery,
) -> Result<Value, ProblemDetails> {
    let org = ctx.org_id.as_str();
    match q {
        MonthCloseQuery::Preflight {
            book_code,
            posting_period,
        } => {
            let end = period_end_date(&posting_period)?;
            let pol_raw: Option<String> = conn
                .query_row(
                    "SELECT value FROM org_setting WHERE org_id=?1 AND key='ledger.month_close_policy'",
                    params![org],
                    |r| r.get("value"),
                )
                .optional()
                .map_err(db_err)?;
            let max_days = pol_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<PinnedMonthClosePolicy>(s).ok())
                .map_or(3, |p| p.transit_max_business_days);
            let inp_key = format!(
                "ledger.month_close_inputs.{}.{posting_period}",
                book_code.as_str()
            );
            let sd_raw: Option<String> = conn
                .query_row(
                    "SELECT value FROM org_setting WHERE org_id=?1 AND key=?2",
                    params![org, inp_key],
                    |r| r.get("value"),
                )
                .optional()
                .map_err(db_err)?;
            let sd: MonthCloseStageData = sd_raw
                .as_deref()
                .map(|s| serde_json::from_str(s).map_err(db_err))
                .transpose()?
                .unwrap_or_default();
            let rep = PrecheckAuditEngine::evaluate(&posting_period, end, max_days, &sd.precheck);
            serde_json::to_value(rep).map_err(db_err)
        }
        MonthCloseQuery::Runs {
            book_code,
            posting_period,
        } => {
            let mut stmt = conn
                .prepare(
                    "SELECT id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                            input_fingerprint,superseded_run_id,precheck_36_report_jcs,\
                            pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at \
                     FROM fin_month_close_run \
                     WHERE org_id=?1 AND book_code=?2 AND posting_period=?3 \
                     ORDER BY started_at ASC, id ASC",
                )
                .map_err(db_err)?;
            let items: Vec<Value> = stmt
                .query_map(params![org, book_code.as_str(), posting_period], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>("id")?,
                        "bookCode": r.get::<_, String>("book_code")?,
                        "postingPeriod": r.get::<_, String>("posting_period")?,
                        "isYearReformation": r.get::<_, i64>("is_year_reformation")? != 0,
                        "licenseAdmissionEpoch": r.get::<_, i64>("license_admission_epoch")?,
                        "inputFingerprint": r.get::<_, String>("input_fingerprint")?,
                        "supersededRunId": r.get::<_, Option<String>>("superseded_run_id")?,
                        "precheckReportJcs": r.get::<_, String>("precheck_36_report_jcs")?,
                        "pbu18RoundedTermsCount": r.get::<_, i64>("pbu18_rounded_terms_count")?,
                        "pbu18IdentityResidualMinor": r.get::<_, i64>("pbu18_identity_residual_minor")?,
                        "status": r.get::<_, String>("status")?,
                        "startedAt": r.get::<_, i64>("started_at")?,
                        "completedAt": r.get::<_, Option<i64>>("completed_at")?,
                    }))
                })
                .map_err(db_err)?
                .collect::<Result<_, _>>()
                .map_err(db_err)?;
            Ok(json!({ "runs": items }))
        }
        MonthCloseQuery::Vat170 {
            close_run_id,
            vat_period,
        } => {
            let mut stmt = conn
                .prepare(
                    "SELECT id,close_run_id,vat_period,taxable_revenue_minor,exempt_revenue_149_minor,\
                            exempt_cost_share_ppm,barrier_5pct_passed,mixed_pool_vat_19_minor,\
                            deductible_6802_minor,capitalized_cost_minor,posted_entry_id \
                     FROM tax_vat_170_proportion_snap \
                     WHERE org_id=?1 AND (?2 IS NULL OR close_run_id=?2) AND (?3 IS NULL OR vat_period=?3) \
                     ORDER BY created_at ASC, id ASC",
                )
                .map_err(db_err)?;
            let items: Vec<Value> = stmt
                .query_map(
                    params![
                        org,
                        close_run_id.as_ref().map(aifina_core::PrefixedUlid::as_str),
                        vat_period
                    ],
                    |r| {
                        Ok(json!({
                            "id": r.get::<_, String>("id")?,
                            "closeRunId": r.get::<_, String>("close_run_id")?,
                            "vatPeriod": r.get::<_, String>("vat_period")?,
                            "taxableRevenueMinor": r.get::<_, i64>("taxable_revenue_minor")?,
                            "exemptRevenue149Minor": r.get::<_, i64>("exempt_revenue_149_minor")?,
                            "exemptCostSharePpm": r.get::<_, i64>("exempt_cost_share_ppm")?,
                            "barrier5pctPassed": r.get::<_, i64>("barrier_5pct_passed")? != 0,
                            "mixedPoolVat19Minor": r.get::<_, i64>("mixed_pool_vat_19_minor")?,
                            "deductible6802Minor": r.get::<_, i64>("deductible_6802_minor")?,
                            "capitalizedCostMinor": r.get::<_, i64>("capitalized_cost_minor")?,
                            "postedEntryId": r.get::<_, Option<String>>("posted_entry_id")?,
                        }))
                    },
                )
                .map_err(db_err)?
                .collect::<Result<_, _>>()
                .map_err(db_err)?;
            Ok(json!({ "snapshots": items }))
        }
        MonthCloseQuery::DeferredBalances { close_run_id } => {
            let mut stmt = conn
                .prepare(
                    "SELECT id,pbu18_category,pbu18_origin,taxable_td_sum_minor,deductible_td_sum_minor,\
                            profit_tax_rate_num,profit_tax_rate_den,target_ona_09_minor,target_ono_77_minor,\
                            delta_ona_09_minor,delta_ono_77_minor,rate_change_remeasure_minor,posted_entry_id \
                     FROM tax_deferred_balance_snap \
                     WHERE org_id=?1 AND close_run_id=?2 ORDER BY pbu18_category, pbu18_origin, id",
                )
                .map_err(db_err)?;
            let items: Vec<Value> = stmt
                .query_map(params![org, close_run_id.as_str()], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>("id")?,
                        "pbu18Category": r.get::<_, String>("pbu18_category")?,
                        "pbu18Origin": r.get::<_, String>("pbu18_origin")?,
                        "taxableTdSumMinor": r.get::<_, i64>("taxable_td_sum_minor")?,
                        "deductibleTdSumMinor": r.get::<_, i64>("deductible_td_sum_minor")?,
                        "rateNum": r.get::<_, i64>("profit_tax_rate_num")?,
                        "rateDen": r.get::<_, i64>("profit_tax_rate_den")?,
                        "targetOna09Minor": r.get::<_, i64>("target_ona_09_minor")?,
                        "targetOno77Minor": r.get::<_, i64>("target_ono_77_minor")?,
                        "deltaOna09Minor": r.get::<_, i64>("delta_ona_09_minor")?,
                        "deltaOno77Minor": r.get::<_, i64>("delta_ono_77_minor")?,
                        "rateChangeRemeasureMinor": r.get::<_, i64>("rate_change_remeasure_minor")?,
                        "postedEntryId": r.get::<_, Option<String>>("posted_entry_id")?,
                    }))
                })
                .map_err(db_err)?
                .collect::<Result<_, _>>()
                .map_err(db_err)?;
            Ok(json!({ "balances": items }))
        }
        MonthCloseQuery::DeferredItems { close_run_id } => {
            let mut stmt = conn
                .prepare(
                    "SELECT id,pbu18_category,pbu18_origin,object_kind,balance_nature,object_ulid,\
                            carrying_bu_minor,carrying_nu_minor,opening_td_minor,originated_td_minor,\
                            settled_td_minor,closing_td_minor,deferred_tax_minor \
                     FROM tax_deferred_item_snap \
                     WHERE org_id=?1 AND close_run_id=?2 ORDER BY pbu18_category, object_ulid, id",
                )
                .map_err(db_err)?;
            let items: Vec<Value> = stmt
                .query_map(params![org, close_run_id.as_str()], |r| {
                    Ok(json!({
                        "id": r.get::<_, String>("id")?,
                        "pbu18Category": r.get::<_, String>("pbu18_category")?,
                        "pbu18Origin": r.get::<_, String>("pbu18_origin")?,
                        "objectKind": r.get::<_, String>("object_kind")?,
                        "balanceNature": r.get::<_, String>("balance_nature")?,
                        "objectUlid": r.get::<_, String>("object_ulid")?,
                        "carryingBuMinor": r.get::<_, i64>("carrying_bu_minor")?,
                        "carryingNuMinor": r.get::<_, i64>("carrying_nu_minor")?,
                        "openingTdMinor": r.get::<_, i64>("opening_td_minor")?,
                        "originatedTdMinor": r.get::<_, i64>("originated_td_minor")?,
                        "settledTdMinor": r.get::<_, i64>("settled_td_minor")?,
                        "closingTdMinor": r.get::<_, i64>("closing_td_minor")?,
                        "deferredTaxMinor": r.get::<_, i64>("deferred_tax_minor")?,
                    }))
                })
                .map_err(db_err)?
                .collect::<Result<_, _>>()
                .map_err(db_err)?;
            Ok(json!({ "items": items }))
        }
    }
}
