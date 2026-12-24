//! Read-only plan-vs-fact variance on a selected budget revision and organization-timezone date.
use super::super::helpers::{encode, field, inaccessible, invalid, optional_row};
use super::budget;
use super::budget_publish::SUPPORTED_BUDGET_SCHEMA_VERSION;
use aifina_core::{CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;
use serde::{Deserialize, Serialize};
use serde_json::json;

/// Source classification for confirmed expenditure entering plan-vs-fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactBasis {
    /// Confirmed bank debit (e.g. settled movement reconciled per B28).
    ConfirmedBankDebit,
    /// Explicitly confirmed zero expenditure for the period.
    ZeroConfirmedExpense,
    /// Reconciliation is still open or incomplete; variance must stay null.
    IncompleteReconciliation,
}

/// Sign of `fact - plan`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VarianceSign {
    /// Confirmed expenditure is below plan (`fact - plan < 0`).
    UnderPlan,
    /// Confirmed expenditure equals plan (`fact - plan == 0`).
    OnPlan,
    /// Confirmed expenditure exceeds plan (`fact - plan > 0`).
    OverPlan,
}

/// Convert Unix epoch milliseconds and fixed timezone offset (minutes) into `(YYYY-MM-DD, YYYY-MM)`.
pub fn org_local_date_and_month(
    epoch_ms: i64,
    tz_offset_minutes: i32,
) -> Result<(String, String), ProblemDetails> {
    if !(-840..=840).contains(&tz_offset_minutes) {
        return Err(invalid("orgTzOffsetMinutes must be within -840..=840"));
    }
    let offset_ms = i64::from(tz_offset_minutes)
        .checked_mul(60_000)
        .ok_or_else(|| invalid("timezone offset overflow"))?;
    let local_ms = epoch_ms
        .checked_add(offset_ms)
        .ok_or_else(|| invalid("epoch timestamp overflow"))?;
    let days = local_ms.div_euclid(86_400_000);
    // Howard Hinnant civil_from_days (pure integer, exact proleptic Gregorian calendar).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = y + i64::from(m <= 2);
    let date = format!("{year:04}-{m:02}-{d:02}");
    let month = format!("{year:04}-{m:02}");
    Ok((date, month))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PlanFactFilter {
    limit_id: PrefixedUlid,
    #[serde(default)]
    schema_version: Option<i64>,
    #[serde(default)]
    period_month: Option<String>,
    #[serde(default)]
    revision_no: Option<i64>,
    #[serde(default)]
    as_of_epoch_ms: Option<i64>,
    #[serde(default)]
    org_tz_offset_minutes: Option<i32>,
    #[serde(default)]
    confirmed_fact: Option<Money>,
    #[serde(default)]
    fact_basis: Option<FactBasis>,
    #[serde(default)]
    fact_snapshot_id: Option<String>,
    #[serde(default)]
    fact_evidence_refs: Vec<String>,
    #[serde(default)]
    reconciliation_complete: Option<bool>,
}

fn validate_period(month: &str) -> Result<(), ProblemDetails> {
    if month.len() != 7 || month.as_bytes().get(4) != Some(&b'-') {
        return Err(invalid("periodMonth must be YYYY-MM"));
    }
    aifina_core::BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
    Ok(())
}

/// Evaluate plan-vs-fact variance on an explicit or latest period revision without mutating state.
pub(super) async fn evaluate(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    filters: &str,
) -> Result<String, ProblemDetails> {
    let f: PlanFactFilter = serde_json::from_str(filters).map_err(invalid)?;
    if let Some(v) = f.schema_version
        && v != SUPPORTED_BUDGET_SCHEMA_VERSION
    {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.unsupported_schema_version",
            "Unsupported budget schemaVersion",
        )
        .with_status(426));
    }
    if f.revision_no.is_some_and(|n| n < 1) {
        return Err(invalid("revisionNo must be >= 1"));
    }

    let (as_of_local_date, derived_month) = match (f.as_of_epoch_ms, f.org_tz_offset_minutes) {
        (Some(ms), Some(off)) => {
            let (d, m) = org_local_date_and_month(ms, off)?;
            (Some(d), Some(m))
        }
        (None, None) => (None, None),
        _ => {
            return Err(invalid(
                "asOfEpochMs and orgTzOffsetMinutes must both be provided or both omitted",
            ));
        }
    };

    let target_month = match (f.period_month.as_deref(), derived_month.as_deref()) {
        (Some(m), _) => {
            validate_period(m)?;
            m.to_owned()
        }
        (None, Some(m)) => m.to_owned(),
        (None, None) => {
            return Err(invalid(
                "Provide periodMonth or asOfEpochMs+orgTzOffsetMinutes",
            ));
        }
    };

    let id = f.limit_id.as_str();
    let mut head_args = budget::scope_args(ctx);
    head_args.push(id.into());
    let head_sql = format!(
        "{} SELECT l.id,l.currency_code,c.split_status,c.active_revision_id,
         CAST(c.active_revision_no AS TEXT) AS active_revision_no,
         CAST(c.request_reserved_minor AS TEXT) AS request_reserved_minor,
         CAST(c.execution_reserved_minor AS TEXT) AS execution_reserved_minor,
         CAST(c.executed_minor AS TEXT) AS executed_minor,
         CAST(c.legacy_unsplit_reserved_minor AS TEXT) AS legacy_unsplit_reserved_minor
         FROM trs_bdds_limit l
         JOIN visible v ON v.org_id=l.org_id AND v.id=l.id
         LEFT JOIN trs_budget_counter c ON c.org_id=l.org_id AND c.id=l.id
         WHERE l.id=$4",
        budget::VISIBLE
    );
    let head = optional_row(db, &head_sql, head_args)
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(inaccessible)?;
    let currency: CurrencyCode = field(&head, "currency_code")?.parse().map_err(invalid)?;

    let opt_money = |k: &str| -> Result<Option<Money>, ProblemDetails> {
        head.get(k)
            .map(|v| Money::new(v.parse().map_err(invalid)?, currency).map_err(invalid))
            .transpose()
    };

    let rev_row = if let Some(req_rev) = f.revision_no {
        let mut args = budget::scope_args(ctx);
        args.push(id.into());
        args.push(req_rev.into());
        let sql = format!(
            "{} SELECT r.id,CAST(r.revision_no AS TEXT) AS revision_no,r.period_month,
             r.period_start_day,r.period_end_day,r.currency_code,
             CAST(r.plan_limit_minor AS TEXT) AS plan_limit_minor,
             CAST(r.execution_limit_minor AS TEXT) AS execution_limit_minor,
             r.policy,r.execution_policy,r.author_principal_id,r.basis_ref,
             CAST(r.policy_epoch AS TEXT) AS policy_epoch
             FROM trs_budget_revision r
             JOIN visible v ON v.org_id=r.org_id AND v.id=r.limit_id
             WHERE r.limit_id=$4 AND r.revision_no=$5",
            budget::VISIBLE
        );
        let row = optional_row(db, &sql, args)
            .await?
            .map(|r| r.to_text_map())
            .ok_or_else(inaccessible)?;
        if field(&row, "period_month")? != target_month {
            return Err(invalid(format!(
                "Revision {req_rev} belongs to {}, not {target_month}",
                field(&row, "period_month")?
            )));
        }
        Some(row)
    } else {
        let mut args = budget::scope_args(ctx);
        args.push(id.into());
        args.push(target_month.as_str().into());
        let sql = format!(
            "{} SELECT r.id,CAST(r.revision_no AS TEXT) AS revision_no,r.period_month,
             r.period_start_day,r.period_end_day,r.currency_code,
             CAST(r.plan_limit_minor AS TEXT) AS plan_limit_minor,
             CAST(r.execution_limit_minor AS TEXT) AS execution_limit_minor,
             r.policy,r.execution_policy,r.author_principal_id,r.basis_ref,
             CAST(r.policy_epoch AS TEXT) AS policy_epoch
             FROM trs_budget_revision r
             JOIN visible v ON v.org_id=r.org_id AND v.id=r.limit_id
             WHERE r.limit_id=$4 AND r.period_month=$5
             ORDER BY r.revision_no DESC LIMIT 1",
            budget::VISIBLE
        );
        optional_row(db, &sql, args).await?.map(|r| r.to_text_map())
    };

    let (plan_status, selected_revision, plan_money) = if let Some(r) = rev_row {
        let rev_currency: CurrencyCode = field(&r, "currency_code")?.parse().map_err(invalid)?;
        if rev_currency != currency {
            return Err(invalid(
                "ERR_BUDGET_CURRENCY_MISMATCH: revision currency mismatch",
            ));
        }
        let plan = Money::new(
            field(&r, "plan_limit_minor")?.parse().map_err(invalid)?,
            currency,
        )
        .map_err(invalid)?;
        let exec_limit = r
            .get("execution_limit_minor")
            .map(|v| Money::new(v.parse().map_err(invalid)?, currency).map_err(invalid))
            .transpose()?;
        let selected = json!({
            "revisionId": field(&r, "id")?,
            "revisionNo": field(&r, "revision_no")?.parse::<i64>().map_err(invalid)?,
            "periodMonth": field(&r, "period_month")?,
            "periodStartDay": field(&r, "period_start_day")?,
            "periodEndDay": field(&r, "period_end_day")?,
            "planLimit": plan,
            "executionLimit": exec_limit,
            "policy": field(&r, "policy")?,
            "executionPolicy": r.get("execution_policy"),
            "authorPrincipalId": field(&r, "author_principal_id")?,
            "basisRef": field(&r, "basis_ref")?,
            "policyEpoch": field(&r, "policy_epoch")?.parse::<i64>().map_err(invalid)?,
        });
        ("published", Some(selected), Some(plan))
    } else {
        ("no_plan", None, None)
    };

    let recon_complete = f
        .reconciliation_complete
        .unwrap_or(f.fact_basis != Some(FactBasis::IncompleteReconciliation));
    let (fact_status, effective_fact, effective_basis) =
        if !recon_complete || f.fact_basis == Some(FactBasis::IncompleteReconciliation) {
            (
                "incomplete_reconciliation",
                None,
                Some(FactBasis::IncompleteReconciliation),
            )
        } else if let Some(fact) = f.confirmed_fact {
            if fact.currency != currency {
                return Err(invalid(
                    "ERR_BUDGET_CURRENCY_MISMATCH: confirmedFact currency does not match budget",
                ));
            }
            if fact.minor < 0 {
                return Err(invalid("confirmedFact must be nonnegative"));
            }
            if fact.minor == 0 {
                (
                    "confirmed_zero",
                    Some(fact),
                    Some(f.fact_basis.unwrap_or(FactBasis::ZeroConfirmedExpense)),
                )
            } else {
                (
                    "confirmed",
                    Some(fact),
                    Some(f.fact_basis.unwrap_or(FactBasis::ConfirmedBankDebit)),
                )
            }
        } else {
            ("missing", None, f.fact_basis)
        };

    let (fact_minus_plan, variance_sign) = match (plan_money, effective_fact) {
        (Some(plan), Some(fact)) => {
            let diff = fact.checked_sub(plan).map_err(invalid)?;
            let sign = if diff.minor < 0 {
                VarianceSign::UnderPlan
            } else if diff.minor > 0 {
                VarianceSign::OverPlan
            } else {
                VarianceSign::OnPlan
            };
            (Some(diff), Some(sign))
        }
        _ => (None, None),
    };

    let mut evidence_refs = f.fact_evidence_refs;
    evidence_refs.sort();
    evidence_refs.dedup();

    encode(&json!({
        "schemaVersion": SUPPORTED_BUDGET_SCHEMA_VERSION,
        "limitId": id,
        "periodMonth": target_month,
        "asOfLocalDate": as_of_local_date,
        "orgTzOffsetMinutes": f.org_tz_offset_minutes,
        "currency": currency,
        "planStatus": plan_status,
        "selectedRevision": selected_revision,
        "activeRevisionId": head.get("active_revision_id"),
        "activeRevisionNo": head.get("active_revision_no").map(|s| s.parse::<i64>()).transpose().map_err(invalid)?,
        "reserves": {
            "splitStatus": head.get("split_status"),
            "requestReserved": opt_money("request_reserved_minor")?,
            "executionReserved": opt_money("execution_reserved_minor")?,
            "executed": opt_money("executed_minor")?,
            "legacyUnsplitReserved": opt_money("legacy_unsplit_reserved_minor")?,
        },
        "reconciliationComplete": recon_complete,
        "factStatus": fact_status,
        "factBasis": effective_basis,
        "factSnapshotId": f.fact_snapshot_id,
        "factEvidenceRefs": evidence_refs,
        "fact": effective_fact,
        "plan": plan_money,
        "factMinusPlan": fact_minus_plan,
        "varianceSign": variance_sign,
    }))
}
