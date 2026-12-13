//! SQLite 3.54+ STRICT named-column `SemanticQuery` readers for month-close preflight, runs, VAT 170, and PBU 18.
//! All external monetary fields strictly emit L0 wire objects `{ "currency": "...", "minor": "..." }`.

use aifina_core::{ProblemDetails, TenantCtx, WireMoney};
use aifina_ledger::adapters::month_close::MonthCloseQuery;
use aifina_ledger::domain::month_close::period_end_date;
use aifina_ledger::domain::month_close::precheck::PrecheckAuditEngine;
use aifina_ledger::ports::month_close::MonthCloseInputs;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::db_err;
use super::ledger_facts::load_live_precheck_facts;
use super::policy_loader::{end_epoch_ms, load_org_currency, resolve_policy_from_pack};

pub(crate) fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    q: MonthCloseQuery,
) -> Result<Value, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let copilot = matches!(q, MonthCloseQuery::Copilot { .. });
    if copilot && (ctx.visible_direction_ids != "*" || !ctx.read_sensitive) {
        return Err(crate::adapters::reports::partial_error());
    }
    let cur = load_org_currency(conn, org)?;
    match q {
        MonthCloseQuery::Preflight {
            book_code,
            posting_period,
        }
        | MonthCloseQuery::Copilot {
            book_code,
            posting_period,
        } => {
            let end = period_end_date(&posting_period)?;
            let policy = if copilot {
                None
            } else {
                Some(resolve_policy_from_pack(conn, org, book_code, end)?)
            };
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
            let sd_str = sd_raw.ok_or_else(|| {
                ProblemDetails::from_code(
                    if copilot {
                        "aifina.copilot.invalid_month_close_inputs"
                    } else {
                        "aifina.ledger.missing_close_inputs"
                    },
                    format!(
                        "month-close inputs missing for {}/{posting_period}",
                        book_code.as_str()
                    ),
                )
                .with_status(422)
            })?;
            let sd = serde_json::from_str::<MonthCloseInputs>(&sd_str)
                .map_err(db_err)?
                .into_minor_units(cur)?;
            let live = load_live_precheck_facts(
                conn,
                org,
                book_code,
                &posting_period,
                end_epoch_ms(end)?,
                cur,
            )?;
            let Some(pol) = policy else {
                use crate::adapters::month_close::copilot;
                let digest = copilot::schedule(&sd)?.pack_sha256.as_str();
                let bytes: Option<Vec<u8>> = conn
                    .query_row(
                        copilot::PACK_SQL,
                        params![org, ctx.tenant_id.as_str(), digest, inp_key, sd_str],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(db_err)?;
                return copilot::findings(&posting_period, cur, sd, live, bytes.as_deref());
            };
            let rep = PrecheckAuditEngine::from_sources(
                &posting_period,
                end,
                pol.transit_max_business_days,
                &sd.precheck,
                live,
                &sd.assets,
            );
            serde_json::to_value(rep).map_err(db_err)
        }
        MonthCloseQuery::Runs {
            book_code,
            posting_period,
        } => {
            let mut stmt = conn
                .prepare(
                    "SELECT id,book_code,posting_period,is_year_reformation,license_admission_epoch,\
                            input_fingerprint,superseded_run_id,precheck_36_report_jcs,completed_stages_jcs,\
                            pbu18_rounded_terms_count,pbu18_identity_residual_minor,status,started_at,completed_at \
                     FROM fin_month_close_run \
                     WHERE org_id=?1 AND book_code=?2 AND posting_period=?3 \
                     ORDER BY started_at ASC, id ASC",
                )
                .map_err(db_err)?;
            let items: Vec<Value> = stmt
                .query_map(params![org, book_code.as_str(), posting_period], |r| {
                    let res: i64 = r.get("pbu18_identity_residual_minor")?;
                    Ok(json!({
                        "id": r.get::<_, String>("id")?,
                        "bookCode": r.get::<_, String>("book_code")?,
                        "postingPeriod": r.get::<_, String>("posting_period")?,
                        "isYearReformation": r.get::<_, i64>("is_year_reformation")? != 0,
                        "licenseAdmissionEpoch": r.get::<_, i64>("license_admission_epoch")?,
                        "inputFingerprint": r.get::<_, String>("input_fingerprint")?,
                        "supersededRunId": r.get::<_, Option<String>>("superseded_run_id")?,
                        "precheckReportJcs": r.get::<_, String>("precheck_36_report_jcs")?,
                        "completedStagesJcs": r.get::<_, String>("completed_stages_jcs")?,
                        "pbu18RoundedTermsCount": r.get::<_, i64>("pbu18_rounded_terms_count")?,
                        "pbu18IdentityResidual": WireMoney::new(res, cur),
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
                            direct_exempt_cost_minor,allocated_ohr_exempt_minor,total_aggregate_cost_minor,\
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
                            "taxableRevenue": WireMoney::new(r.get::<_, i64>("taxable_revenue_minor")?, cur),
                            "exemptRevenue149": WireMoney::new(r.get::<_, i64>("exempt_revenue_149_minor")?, cur),
                            "directExemptCost": WireMoney::new(r.get::<_, i64>("direct_exempt_cost_minor")?, cur),
                            "allocatedOhrExempt": WireMoney::new(r.get::<_, i64>("allocated_ohr_exempt_minor")?, cur),
                            "totalAggregateCost": WireMoney::new(r.get::<_, i64>("total_aggregate_cost_minor")?, cur),
                            "exemptCostSharePpm": r.get::<_, i64>("exempt_cost_share_ppm")?,
                            "barrier5pctPassed": r.get::<_, i64>("barrier_5pct_passed")? != 0,
                            "mixedPoolVat19": WireMoney::new(r.get::<_, i64>("mixed_pool_vat_19_minor")?, cur),
                            "deductible6802": WireMoney::new(r.get::<_, i64>("deductible_6802_minor")?, cur),
                            "capitalizedCost": WireMoney::new(r.get::<_, i64>("capitalized_cost_minor")?, cur),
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
                    "SELECT id,pbu18_category,pbu18_origin,carrying_bu_minor,carrying_nu_minor,\
                            taxable_td_sum_minor,deductible_td_sum_minor,\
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
                        "carryingBu": WireMoney::new(r.get::<_, i64>("carrying_bu_minor")?, cur),
                        "carryingNu": WireMoney::new(r.get::<_, i64>("carrying_nu_minor")?, cur),
                        "taxableTdSum": WireMoney::new(r.get::<_, i64>("taxable_td_sum_minor")?, cur),
                        "deductibleTdSum": WireMoney::new(r.get::<_, i64>("deductible_td_sum_minor")?, cur),
                        "rateNum": r.get::<_, i64>("profit_tax_rate_num")?,
                        "rateDen": r.get::<_, i64>("profit_tax_rate_den")?,
                        "targetOna09": WireMoney::new(r.get::<_, i64>("target_ona_09_minor")?, cur),
                        "targetOno77": WireMoney::new(r.get::<_, i64>("target_ono_77_minor")?, cur),
                        "deltaOna09": WireMoney::new(r.get::<_, i64>("delta_ona_09_minor")?, cur),
                        "deltaOno77": WireMoney::new(r.get::<_, i64>("delta_ono_77_minor")?, cur),
                        "rateChangeRemeasure": WireMoney::new(r.get::<_, i64>("rate_change_remeasure_minor")?, cur),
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
                        "carryingBu": WireMoney::new(r.get::<_, i64>("carrying_bu_minor")?, cur),
                        "carryingNu": WireMoney::new(r.get::<_, i64>("carrying_nu_minor")?, cur),
                        "openingTd": WireMoney::new(r.get::<_, i64>("opening_td_minor")?, cur),
                        "originatedTd": WireMoney::new(r.get::<_, i64>("originated_td_minor")?, cur),
                        "settledTd": WireMoney::new(r.get::<_, i64>("settled_td_minor")?, cur),
                        "closingTd": WireMoney::new(r.get::<_, i64>("closing_td_minor")?, cur),
                        "deferredTax": WireMoney::new(r.get::<_, i64>("deferred_tax_minor")?, cur),
                    }))
                })
                .map_err(db_err)?
                .collect::<Result<_, _>>()
                .map_err(db_err)?;
            Ok(json!({ "items": items }))
        }
    }
}
