//! Authoritative DB guard checks (B43, B39, reschedule policy) and B32 calendar rebuild
//! for treasurer calendar deferral decisions (`B45b`).
use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, Money, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;

use super::super::helpers::{Row, field, invalid, optional_row, parsed, query_text_rows};
use super::deferral::{ObligationSnapshot, basis_denied};
use super::deferral_decision::DEFERRAL_POLICY_KEY_PREFIX;
use super::{budget, projection};
use crate::bdds_guard::{LimitPolicy, Reservation};
use crate::budget_limits::{BudgetKind, BudgetLimitPool};
use crate::calendar_deferral::DeferralCalendarSummary;
use crate::payment_calendar::{
    AccountDay, AccountRestriction, CalendarCell, CalendarMovement, PaymentCalendarMatrixService,
};
use crate::payment_request::PaymentRequestDraft;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReschedulePolicyRow {
    reschedule_allowed: bool,
}

fn parse_policy(raw: &str) -> Result<LimitPolicy, ProblemDetails> {
    match raw {
        "SIGNAL" => Ok(LimitPolicy::Signal),
        "BLOCKING_ESCALATE" => Ok(LimitPolicy::BlockingEscalate),
        _ => Err(invalid("Unsupported budget limit policy")),
    }
}

fn opt_i64(row: &Row, col: &str, default: i64) -> Result<i64, ProblemDetails> {
    row.get(col)
        .filter(|s| !s.is_empty())
        .map(|s| s.parse::<i64>().map_err(invalid))
        .transpose()
        .map(|v| v.unwrap_or(default))
}

fn opt_policy(row: &Row, col: &str, default: LimitPolicy) -> Result<LimitPolicy, ProblemDetails> {
    row.get(col)
        .filter(|s| !s.is_empty())
        .map(|s| parse_policy(s))
        .transpose()
        .map(|v| v.unwrap_or(default))
}

fn build_pool(
    ctx: &TenantCtx,
    period: String,
    line_id: PrefixedUlid,
    cur: CurrencyCode,
    (req_limit, exec_limit, base_policy, exec_policy): (i64, i64, LimitPolicy, LimitPolicy),
    (req_res, exec_res, executed): (i64, i64, i64),
) -> Result<BudgetLimitPool, ProblemDetails> {
    let mut pool = BudgetLimitPool::new(
        ctx.org_id.clone(),
        BudgetKind::Bdds,
        period,
        line_id,
        Money::new(req_limit, cur).map_err(invalid)?,
        Money::new(exec_limit, cur).map_err(invalid)?,
        base_policy,
    )?
    .with_opening_balances(
        Money::new(req_res, cur).map_err(invalid)?,
        Money::new(exec_res, cur).map_err(invalid)?,
        Money::new(executed, cur).map_err(invalid)?,
    )?;
    pool.set_execution_policy(exec_policy);
    Ok(pool)
}

/// Year-month prefix (`YYYY-MM`) of a `BusinessDate`.
pub(super) fn year_month(day: BusinessDate) -> String {
    let s = day.to_string();
    s.get(..7).unwrap_or(&s).to_owned()
}

/// B43 check: `true` if any payment order is past `DRAFT` or any draft sync job is not `DONE`.
pub(super) async fn has_in_flight_handoff(
    db: &mut impl DualDbSqlTx,
    org: &str,
    obligation_id: &PaymentId,
) -> Result<bool, ProblemDetails> {
    let row = optional_row(
        db,
        "SELECT CASE WHEN EXISTS ( \
            SELECT 1 FROM bnk_payment_order_58n \
            WHERE org_id=$1 AND id=$2 AND state<>'DRAFT' \
         ) OR EXISTS ( \
            SELECT 1 FROM bnk_sync_job \
            WHERE org_id=$1 AND id=$2 AND job_kind='DRAFT' AND state<>'DONE' \
         ) THEN 1 ELSE 0 END AS in_flight",
        vec![org.into(), obligation_id.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map());
    Ok(matches!(
        row.as_ref()
            .and_then(|r| r.get("in_flight").map(String::as_str)),
        Some("1" | "true" | "t")
    ))
}

/// Check state, quarantine hold, optional contract policy (`org_setting`), and funding account.
pub(super) async fn check_reschedule_allowed(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    obligation_id: &PaymentId,
    obligation: &ObligationSnapshot,
    requested_day: BusinessDate,
) -> Result<bool, ProblemDetails> {
    if obligation.bec_quarantine_hold
        || !matches!(
            obligation.state.as_str(),
            "APPROVED_IN_CALENDAR" | "PARTIALLY_PAID"
        )
    {
        return Ok(false);
    }
    let key = format!("{DEFERRAL_POLICY_KEY_PREFIX}{obligation_id}");
    if let Some(row) = optional_row(
        db,
        "SELECT value FROM org_setting WHERE org_id=$1 AND key=$2",
        vec![ctx.org_id.as_str().into(), key.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map())
    {
        let policy: ReschedulePolicyRow =
            serde_json::from_str(field(&row, "value")?).map_err(invalid)?;
        if !policy.reschedule_allowed {
            return Ok(false);
        }
    }
    let draft = PaymentRequestDraft {
        org_id: ctx.org_id.clone(),
        id: obligation_id.clone(),
        limit_id: obligation.limit_id.parse().map_err(invalid)?,
        initiator: obligation.initiator_principal_id.parse().map_err(invalid)?,
        payer_account_id: obligation.payer_account_id.parse().map_err(invalid)?,
        payee_id: obligation.payee_id.parse().map_err(invalid)?,
        payee_account: obligation.payee_account.clone(),
        earmarked_contract: obligation.earmarked_contract.clone(),
        planned_day: requested_day,
        statutory_priority_21: obligation.statutory_priority_21,
        priority_bucket: obligation.priority_bucket,
        amount: obligation.amount,
    };
    Ok(projection::check_funding_account(db, ctx, &draft)
        .await
        .is_ok())
}

/// B39 source execution-limit verification via [`BudgetLimitPool`].
pub(super) async fn check_source_execution_limit(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    obligation: &ObligationSnapshot,
) -> Result<bool, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let limit_row = optional_row(
        db,
        "SELECT l.currency_code, l.policy, s.period_month, \
         CAST(l.limit_minor AS TEXT) AS limit_minor, \
         CAST(l.reserved_minor AS TEXT) AS reserved_minor, \
         CAST(l.consumed_minor AS TEXT) AS consumed_minor \
         FROM trs_bdds_limit l JOIN trs_budget_scope s ON s.org_id=l.org_id AND s.id=l.id \
         WHERE l.org_id=$1 AND l.id=$2",
        vec![org.into(), obligation.limit_id.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map())
    .ok_or_else(basis_denied)?;
    let line_currency: CurrencyCode = parsed(&limit_row, "currency_code")?;
    if line_currency != obligation.currency {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_currency_mismatch",
            "Budget line currency does not match payment currency",
        )
        .with_status(422));
    }
    let period = field(&limit_row, "period_month")?.to_owned();
    let plan_limit = parsed::<i64>(&limit_row, "limit_minor")?;
    let legacy_reserved = parsed::<i64>(&limit_row, "reserved_minor")?;
    let legacy_consumed = parsed::<i64>(&limit_row, "consumed_minor")?;
    let base_policy = parse_policy(field(&limit_row, "policy")?)?;
    let line_id: PrefixedUlid = obligation.limit_id.parse().map_err(invalid)?;

    let counter = optional_row(
        db,
        "SELECT currency_code, split_status, active_revision_id, \
         CAST(request_reserved_minor AS TEXT) AS request_reserved_minor, \
         CAST(execution_reserved_minor AS TEXT) AS execution_reserved_minor, \
         CAST(executed_minor AS TEXT) AS executed_minor \
         FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
        vec![org.into(), obligation.limit_id.as_str().into()],
    )
    .await?
    .map(|r| r.to_text_map());

    let (limits, balances) = if let Some(c) = counter {
        if c.get("split_status").map(String::as_str) == Some("UNSPLIT_LEGACY_HOLD") {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.budget_unsplit_legacy_hold",
                "Budget line has unsplit legacy reserve and cannot approve deferral",
            )
            .with_status(409));
        }
        if c.get("currency_code").map(String::as_str) != Some(obligation.currency.as_str()) {
            return Err(ProblemDetails::from_code(
                "aifina.treasury.budget_currency_mismatch",
                "Budget counter currency does not match payment currency",
            )
            .with_status(422));
        }
        let rev = match c.get("active_revision_id").filter(|s| !s.is_empty()) {
            Some(rev_id) => optional_row(
                db,
                "SELECT CAST(plan_limit_minor AS TEXT) AS plan_limit_minor, \
                 CAST(execution_limit_minor AS TEXT) AS execution_limit_minor, \
                 execution_policy \
                 FROM trs_budget_revision WHERE org_id=$1 AND limit_id=$2 AND id=$3",
                vec![
                    org.into(),
                    obligation.limit_id.as_str().into(),
                    rev_id.as_str().into(),
                ],
            )
            .await?
            .map(|r| r.to_text_map()),
            None => None,
        };
        let (p, e, ep) = match rev {
            Some(r) => {
                let p = parsed::<i64>(&r, "plan_limit_minor")?;
                (
                    p,
                    opt_i64(&r, "execution_limit_minor", p)?,
                    opt_policy(&r, "execution_policy", base_policy)?,
                )
            }
            None => (plan_limit, plan_limit, base_policy),
        };
        (
            (p, e, base_policy, ep),
            (
                opt_i64(&c, "request_reserved_minor", legacy_reserved)?,
                opt_i64(&c, "execution_reserved_minor", 0)?,
                opt_i64(&c, "executed_minor", legacy_consumed)?,
            ),
        )
    } else {
        (
            (plan_limit, plan_limit, base_policy, base_policy),
            (legacy_reserved, legacy_reserved, legacy_consumed),
        )
    };

    let exec_limit = limits.1;
    let (_, exec_res, executed) = balances;
    if executed
        .checked_add(exec_res)
        .is_none_or(|sum| sum > exec_limit)
    {
        return Ok(false);
    }
    let mut pool = build_pool(ctx, period, line_id, obligation.currency, limits, balances)?;
    if exec_res < obligation.actual_remainder.minor {
        let delta = Money::new(
            obligation.actual_remainder.minor - exec_res,
            obligation.currency,
        )
        .map_err(invalid)?;
        if pool.execution_overrun(delta)?.minor > 0
            || pool.reserve_execution(delta)? == Reservation::EscalatedCfo
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// B39 cross-month check: requires a verified target-month revision covering `requested_day`
/// and sufficient execution limit in [`BudgetLimitPool`]. Returns `(verified, execution_ok)`.
pub(super) async fn check_cross_month_transfer(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    obligation: &ObligationSnapshot,
    requested_day: BusinessDate,
    target_limit_id: Option<&PrefixedUlid>,
) -> Result<(bool, bool), ProblemDetails> {
    let target_month = year_month(requested_day);
    let target_day_str = requested_day.to_string();
    let mut args = vec![
        ctx.org_id.as_str().into(),
        obligation.limit_id.as_str().into(),
        target_month.as_str().into(),
        obligation.currency.as_str().into(),
        target_day_str.as_str().into(),
    ];
    let filter_id = if let Some(tid) = target_limit_id {
        args.push(tid.as_str().into());
        " AND ts.id=$6"
    } else {
        ""
    };
    let sql = format!(
        "SELECT ts.id, tl.policy, \
         CAST(r.plan_limit_minor AS TEXT) AS plan_limit_minor, \
         CAST(r.execution_limit_minor AS TEXT) AS execution_limit_minor, \
         r.execution_policy, \
         CAST(c.request_reserved_minor AS TEXT) AS request_reserved_minor, \
         CAST(c.execution_reserved_minor AS TEXT) AS execution_reserved_minor, \
         CAST(c.executed_minor AS TEXT) AS executed_minor \
         FROM trs_budget_scope src \
         JOIN trs_budget_scope ts ON ts.org_id=src.org_id \
           AND ts.direction_id=src.direction_id AND ts.article_id=src.article_id \
           AND ts.period_month=$3 \
         JOIN trs_bdds_limit tl ON tl.org_id=ts.org_id AND tl.id=ts.id AND tl.currency_code=$4 \
         JOIN trs_budget_counter c ON c.org_id=ts.org_id AND c.id=ts.id \
           AND c.split_status='VERIFIED' AND c.active_revision_id IS NOT NULL \
           AND c.currency_code=$4 \
         JOIN trs_budget_revision r ON r.org_id=ts.org_id AND r.limit_id=ts.id \
           AND r.id=c.active_revision_id \
           AND r.period_start_day<=$5 AND r.period_end_day>=$5 \
         WHERE src.org_id=$1 AND src.id=$2{filter_id} \
         ORDER BY ts.id LIMIT 1"
    );
    let Some(row) = optional_row(db, &sql, args).await?.map(|r| r.to_text_map()) else {
        return Ok((false, true));
    };
    let plan_limit = parsed::<i64>(&row, "plan_limit_minor")?;
    let exec_limit = opt_i64(&row, "execution_limit_minor", plan_limit)?;
    let base_policy = parse_policy(field(&row, "policy")?)?;
    let exec_policy = opt_policy(&row, "execution_policy", base_policy)?;
    let target_id: PrefixedUlid = field(&row, "id")?.parse().map_err(invalid)?;
    let mut pool = build_pool(
        ctx,
        target_month,
        target_id,
        obligation.currency,
        (plan_limit, exec_limit, base_policy, exec_policy),
        (
            opt_i64(&row, "request_reserved_minor", 0)?,
            opt_i64(&row, "execution_reserved_minor", 0)?,
            opt_i64(&row, "executed_minor", 0)?,
        ),
    )?;
    let exec_ok = pool.execution_overrun(obligation.actual_remainder)?.minor == 0
        && pool.reserve_execution(obligation.actual_remainder)? != Reservation::EscalatedCfo;
    Ok((true, exec_ok))
}

/// Rebuild the cumulative B32 daily calendar projection directly from DB rows for one account.
pub(super) async fn rebuild_account_calendar(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    account_id: &str,
    currency: CurrencyCode,
    paid_r_preserved: Money,
) -> Result<DeferralCalendarSummary, ProblemDetails> {
    let mut args = budget::scope_args(ctx);
    args.push(account_id.into());
    args.push(currency.as_str().into());
    let sql = format!(
        "{} SELECT p.id, p.planned_day, p.currency_code, \
         CAST(p.amount_minor - p.paid_minor AS TEXT) AS outstanding, \
         CAST(p.statutory_priority_21 AS TEXT) AS priority, \
         CAST(p.priority_bucket AS TEXT) AS bucket, \
         p.earmarked_contract, c.igk_contract_id \
         FROM trs_payment_request p \
         JOIN visible v ON v.org_id=p.org_id AND v.id=p.limit_id \
         JOIN bnk_account a ON a.org_id=p.org_id AND a.id=p.payer_account_id \
         JOIN bnk_connection c ON c.org_id=a.org_id AND c.id=a.connection_id \
         WHERE p.org_id=$1 AND p.payer_account_id=$4 AND p.currency_code=$5 \
           AND p.state IN ('APPROVED_IN_CALENDAR','PARTIALLY_PAID') AND p.bec_quarantine_hold=0 \
         ORDER BY p.planned_day, p.statutory_priority_21, p.priority_bucket, p.id",
        budget::VISIBLE
    );
    let rows = query_text_rows(db, &sql, args).await?;
    let zero = Money::zero(currency);
    let mut by_day: BTreeMap<BusinessDate, (AccountRestriction, Vec<CalendarMovement>)> =
        BTreeMap::new();
    for r in rows {
        let day = BusinessDate::parse(field(&r, "planned_day")?).map_err(invalid)?;
        let amount = Money::new(parsed::<i64>(&r, "outstanding")?, currency).map_err(invalid)?;
        let restriction = match r.get("igk_contract_id").filter(|s| !s.is_empty()) {
            Some(c) => AccountRestriction::Earmarked(c.parse().map_err(invalid)?),
            None => AccountRestriction::Operating,
        };
        by_day
            .entry(day)
            .or_insert_with(|| (restriction, Vec::new()))
            .1
            .push(CalendarMovement {
                id: field(&r, "id")?.parse().map_err(invalid)?,
                statutory_priority_21: parsed(&r, "priority")?,
                priority_bucket: parsed(&r, "bucket")?,
                cash: zero.checked_sub(amount).map_err(invalid)?,
                earmarked_contract: r
                    .get("earmarked_contract")
                    .filter(|s| !s.is_empty())
                    .map(|v| v.parse())
                    .transpose()
                    .map_err(invalid)?,
            });
    }

    let first_day = by_day.keys().next().copied();
    let opening = match first_day {
        Some(fd) if ctx.read_sensitive && ctx.visible_direction_ids == "*" => optional_row(
            db,
            "SELECT CAST(opening_minor AS TEXT) AS opening_minor FROM bnk_daily_balance \
             WHERE org_id=$1 AND account_id=$2 AND currency_code=$3 AND balance_date<=$4 \
             ORDER BY balance_date DESC LIMIT 1",
            vec![
                ctx.org_id.as_str().into(),
                account_id.into(),
                currency.as_str().into(),
                fd.to_string().into(),
            ],
        )
        .await?
        .and_then(|r| r.to_text_map().get("opening_minor").cloned())
        .map(|s| s.parse::<i64>().map_err(invalid))
        .transpose()?
        .map_or(Ok(zero), |m| Money::new(m, currency).map_err(invalid))?,
        _ => zero,
    };

    let account_ulid: PrefixedUlid = account_id.parse().map_err(invalid)?;
    let mut running = opening;
    let mut closings = BTreeMap::new();
    let mut first_negative = None;
    let mut min_entry: Option<(BusinessDate, Money)> = None;
    for (day, (restriction, movements)) in by_day {
        let cell = CalendarCell {
            day,
            org_id: ctx.org_id.clone(),
            bnk_account_id: account_ulid.clone(),
        };
        let mut map = BTreeMap::new();
        map.insert(
            cell.clone(),
            AccountDay {
                opening: running,
                restriction,
                movements,
            },
        );
        let close = PaymentCalendarMatrixService::project(map)?.closing[&cell];
        closings.insert(day, close);
        if first_negative.is_none() && close.minor < 0 {
            first_negative = Some((day, close));
        }
        if min_entry.is_none_or(|(_, prev)| close.minor < prev.minor) {
            min_entry = Some((day, close));
        }
        running = close;
    }
    let (min_day, min_closing) = min_entry.unwrap_or_else(|| {
        (
            first_day.unwrap_or_else(|| {
                BusinessDate::parse("1970-01-01").unwrap_or_else(|_| unreachable!())
            }),
            running,
        )
    });
    Ok(DeferralCalendarSummary {
        closings,
        first_negative_day: first_negative.map(|(d, _)| d),
        first_negative_closing: first_negative.map(|(_, c)| c),
        min_day,
        min_closing,
        paid_r_preserved,
    })
}
