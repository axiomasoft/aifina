//! Read-only plan-vs-fact variance on a selected budget revision and organization-timezone date.
//! Confirmed expenditure, evidence references, and reconciliation completeness are derived strictly
//! from database state (`trs_payment_request`, `bnk_statement_tx`, `bnk_daily_balance` per B28).
use super::super::helpers::{
    ID_CHUNK, bind_ids, encode, field, inaccessible, invalid, optional_row, query_text_rows,
};
use super::budget;
use super::budget_publish::SUPPORTED_BUDGET_SCHEMA_VERSION;
use aifina_core::{CurrencyCode, Money, PrefixedUlid, ProblemDetails, TenantCtx, jcs_sha256_hex};
use aifina_ports::DualDbSqlTx;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Source classification for confirmed expenditure entering plan-vs-fact.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FactBasis {
    /// Confirmed bank debit (settled movement reconciled per B28).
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
}

fn validate_period(month: &str) -> Result<(), ProblemDetails> {
    if month.len() != 7 || month.as_bytes().get(4) != Some(&b'-') {
        return Err(invalid("periodMonth must be YYYY-MM"));
    }
    aifina_core::BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
    Ok(())
}

fn next_month_start(month: &str) -> Result<String, ProblemDetails> {
    validate_period(month)?;
    let year: i32 = month[..4].parse().map_err(invalid)?;
    let mon: u32 = month[5..7].parse().map_err(invalid)?;
    let (ny, nm) = if mon == 12 {
        (year + 1, 1)
    } else {
        (year, mon + 1)
    };
    Ok(format!("{ny:04}-{nm:02}-01"))
}

struct DbFactResolution {
    reconciliation_complete: bool,
    confirmed_minor: i64,
    snapshot_id: Option<String>,
    evidence_refs: Vec<String>,
}

async fn resolve_fact_from_db(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    limit_id: &str,
    currency: CurrencyCode,
    period_start_day: &str,
    period_end_day: &str,
    as_of_local_date: Option<&str>,
) -> Result<DbFactResolution, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let effective_upper_incl = match as_of_local_date {
        Some(d) if d < period_start_day => {
            return Ok(DbFactResolution {
                reconciliation_complete: false,
                confirmed_minor: 0,
                snapshot_id: None,
                evidence_refs: Vec::new(),
            });
        }
        Some(d) if d < period_end_day => Some(d),
        _ => None,
    };

    // 1. Collect accounts and settled bank debit allocations linked to this budget line.
    let mut req_args = budget::scope_args(ctx);
    req_args.push(limit_id.into());
    let req_sql = format!(
        "{} SELECT p.id, p.payer_account_id, p.currency_code, p.settled_rows_jcs
         FROM trs_payment_request p
         JOIN visible v ON v.org_id=p.org_id AND v.id=p.limit_id
         WHERE p.limit_id=$4
         ORDER BY p.id ASC",
        budget::VISIBLE
    );
    let mut relevant_accounts = BTreeSet::new();
    let mut allocated: BTreeMap<String, Money> = BTreeMap::new();
    for row in query_text_rows(db, &req_sql, req_args).await? {
        relevant_accounts.insert(field(&row, "payer_account_id")?.to_owned());
        let raw_settled = field(&row, "settled_rows_jcs")?;
        if raw_settled.trim() == "{}" {
            continue;
        }
        let parsed_map: BTreeMap<String, Money> =
            serde_json::from_str(raw_settled).map_err(invalid)?;
        for (tx_id, amount) in parsed_map {
            if amount.currency != currency {
                return Err(invalid(
                    "ERR_BUDGET_CURRENCY_MISMATCH: settled debit currency does not match budget",
                ));
            }
            if amount.minor <= 0 {
                return Err(invalid("settled debit amount must be positive"));
            }
            if allocated.insert(tx_id.clone(), amount).is_some() {
                return Err(ProblemDetails::from_code(
                    "aifina.treasury.duplicate_debit_allocation",
                    format!("Statement debit {tx_id} is allocated to multiple payment requests"),
                )
                .with_status(409));
            }
        }
    }

    // 2. Verify allocated statement rows against `bnk_statement_tx`.
    let mut recon_complete = true;
    let mut confirmed_minor: i64 = 0;
    let mut evidence_refs = Vec::new();
    let mut required_days: BTreeSet<(String, String)> = BTreeSet::new();

    if !allocated.is_empty() {
        let tx_ids: Vec<&str> = allocated.keys().map(String::as_str).collect();
        let mut found_txs = BTreeMap::new();
        for chunk in tx_ids.chunks(ID_CHUNK) {
            let mut args = vec![org.into()];
            let markers = bind_ids(&mut args, chunk.iter().copied());
            let sql = format!(
                "SELECT id, account_id, booking_date, currency_code,
                        CAST(amount_minor AS TEXT) AS amount_minor,
                        CAST(is_credit AS TEXT) AS is_credit,
                        status
                 FROM bnk_statement_tx
                 WHERE org_id=$1 AND id IN ({markers})
                 ORDER BY id ASC"
            );
            for r in query_text_rows(db, &sql, args).await? {
                found_txs.insert(field(&r, "id")?.to_owned(), r);
            }
        }

        for (tx_id, alloc_money) in &allocated {
            let Some(row) = found_txs.get(tx_id) else {
                recon_complete = false;
                continue;
            };
            let booking_date = field(row, "booking_date")?;
            if booking_date < period_start_day || booking_date >= period_end_day {
                continue;
            }
            if effective_upper_incl.is_some_and(|upper| booking_date > upper) {
                continue;
            }
            let row_ccy: CurrencyCode = field(row, "currency_code")?.parse().map_err(invalid)?;
            if row_ccy != currency {
                return Err(invalid(
                    "ERR_BUDGET_CURRENCY_MISMATCH: statement debit currency does not match budget",
                ));
            }
            let is_credit = matches!(field(row, "is_credit")?, "1" | "true" | "t");
            if is_credit {
                return Err(invalid("allocated statement row must be a debit"));
            }
            let acct = field(row, "account_id")?;
            relevant_accounts.insert(acct.to_owned());
            if field(row, "status")? != "POSTED_SETTLED" {
                recon_complete = false;
                continue;
            }
            let row_minor: i64 = field(row, "amount_minor")?.parse().map_err(invalid)?;
            if alloc_money.minor > row_minor {
                return Err(invalid(
                    "allocated debit amount exceeds statement transaction amount",
                ));
            }
            confirmed_minor = confirmed_minor
                .checked_add(alloc_money.minor)
                .ok_or_else(|| invalid("confirmed fact overflow"))?;
            evidence_refs.push(tx_id.clone());
            required_days.insert((acct.to_owned(), booking_date.to_owned()));
        }
    }

    // 3. Verify B28 reconciliation status in `bnk_daily_balance` for the period window.
    let mut balance_rows = Vec::new();
    if !relevant_accounts.is_empty() {
        let acct_ids: Vec<&str> = relevant_accounts.iter().map(String::as_str).collect();
        for chunk in acct_ids.chunks(ID_CHUNK) {
            let mut args = vec![org.into(), period_start_day.into(), period_end_day.into()];
            let upper_clause = if let Some(upper) = effective_upper_incl {
                args.push(upper.into());
                format!(" AND balance_date <= ${}", args.len())
            } else {
                String::new()
            };
            let markers = bind_ids(&mut args, chunk.iter().copied());
            let sql = format!(
                "SELECT id, account_id, balance_date, currency_code, status,
                        CAST(opening_minor AS TEXT) AS opening_minor,
                        CAST(closing_minor AS TEXT) AS closing_minor,
                        CAST(gl_closing_minor AS TEXT) AS gl_closing_minor,
                        CAST(movement_variance_minor AS TEXT) AS movement_variance_minor,
                        CAST(variance_minor AS TEXT) AS variance_minor
                 FROM bnk_daily_balance
                 WHERE org_id=$1 AND balance_date >= $2 AND balance_date < $3{upper_clause}
                   AND account_id IN ({markers})
                 ORDER BY balance_date ASC, account_id ASC, id ASC"
            );
            balance_rows.extend(query_text_rows(db, &sql, args).await?);
        }
    } else {
        let mut args = vec![
            org.into(),
            period_start_day.into(),
            period_end_day.into(),
            currency.as_str().into(),
        ];
        let upper_clause = if let Some(upper) = effective_upper_incl {
            args.push(upper.into());
            format!(" AND balance_date <= ${}", args.len())
        } else {
            String::new()
        };
        let sql = format!(
            "SELECT id, account_id, balance_date, currency_code, status,
                    CAST(opening_minor AS TEXT) AS opening_minor,
                    CAST(closing_minor AS TEXT) AS closing_minor,
                    CAST(gl_closing_minor AS TEXT) AS gl_closing_minor,
                    CAST(movement_variance_minor AS TEXT) AS movement_variance_minor,
                    CAST(variance_minor AS TEXT) AS variance_minor
             FROM bnk_daily_balance
             WHERE org_id=$1 AND balance_date >= $2 AND balance_date < $3
               AND currency_code=$4{upper_clause}
             ORDER BY balance_date ASC, account_id ASC, id ASC"
        );
        balance_rows.extend(query_text_rows(db, &sql, args).await?);
    }

    let mut reconciled_days = BTreeSet::new();
    let mut snapshot_entries = Vec::new();
    for r in &balance_rows {
        let row_ccy: CurrencyCode = field(r, "currency_code")?.parse().map_err(invalid)?;
        if row_ccy != currency {
            return Err(invalid(
                "ERR_BUDGET_CURRENCY_MISMATCH: daily balance currency does not match budget",
            ));
        }
        let status = field(r, "status")?;
        let mv = field(r, "movement_variance_minor")?;
        let gv = field(r, "variance_minor")?;
        if status == "RECONCILED" && mv == "0" && gv == "0" {
            let acct = field(r, "account_id")?;
            let day = field(r, "balance_date")?;
            reconciled_days.insert((acct.to_owned(), day.to_owned()));
            snapshot_entries.push(json!({
                "id": field(r, "id")?,
                "accountId": acct,
                "balanceDate": day,
                "openingMinor": field(r, "opening_minor")?,
                "closingMinor": field(r, "closing_minor")?,
                "glClosingMinor": field(r, "gl_closing_minor")?,
            }));
        } else {
            recon_complete = false;
        }
    }

    if reconciled_days.is_empty() || !required_days.is_subset(&reconciled_days) {
        recon_complete = false;
    }

    evidence_refs.sort();
    evidence_refs.dedup();
    let snapshot_id = if recon_complete {
        let digest = jcs_sha256_hex(&json!({
            "balances": snapshot_entries,
            "evidenceRefs": evidence_refs,
            "periodStartDay": period_start_day,
            "periodEndDay": period_end_day,
        }))
        .map_err(invalid)?;
        Some(format!("snp_b28_{}", &digest[..16]))
    } else {
        None
    };

    Ok(DbFactResolution {
        reconciliation_complete: recon_complete,
        confirmed_minor,
        snapshot_id,
        evidence_refs,
    })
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

    let (period_start_day, period_end_day, plan_status, selected_revision, plan_money) =
        if let Some(r) = rev_row {
            let rev_currency: CurrencyCode =
                field(&r, "currency_code")?.parse().map_err(invalid)?;
            if rev_currency != currency {
                return Err(invalid(
                    "ERR_BUDGET_CURRENCY_MISMATCH: revision currency mismatch",
                ));
            }
            let start = field(&r, "period_start_day")?.to_owned();
            let end = field(&r, "period_end_day")?.to_owned();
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
                "periodStartDay": start,
                "periodEndDay": end,
                "planLimit": plan,
                "executionLimit": exec_limit,
                "policy": field(&r, "policy")?,
                "executionPolicy": r.get("execution_policy"),
                "authorPrincipalId": field(&r, "author_principal_id")?,
                "basisRef": field(&r, "basis_ref")?,
                "policyEpoch": field(&r, "policy_epoch")?.parse::<i64>().map_err(invalid)?,
            });
            (start, end, "published", Some(selected), Some(plan))
        } else {
            (
                format!("{target_month}-01"),
                next_month_start(&target_month)?,
                "no_plan",
                None,
                None,
            )
        };

    let fact_res = resolve_fact_from_db(
        db,
        ctx,
        id,
        currency,
        &period_start_day,
        &period_end_day,
        as_of_local_date.as_deref(),
    )
    .await?;

    let (fact_status, effective_fact, effective_basis) = if !fact_res.reconciliation_complete {
        (
            "incomplete_reconciliation",
            None,
            Some(FactBasis::IncompleteReconciliation),
        )
    } else if fact_res.confirmed_minor == 0 {
        (
            "confirmed_zero",
            Some(Money::zero(currency)),
            Some(FactBasis::ZeroConfirmedExpense),
        )
    } else {
        (
            "confirmed",
            Some(Money::new(fact_res.confirmed_minor, currency).map_err(invalid)?),
            Some(FactBasis::ConfirmedBankDebit),
        )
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
        "reconciliationComplete": fact_res.reconciliation_complete,
        "factStatus": fact_status,
        "factBasis": effective_basis,
        "factSnapshotId": fact_res.snapshot_id,
        "factEvidenceRefs": fact_res.evidence_refs,
        "fact": effective_fact,
        "plan": plan_money,
        "factMinusPlan": fact_minus_plan,
        "varianceSign": variance_sign,
    }))
}
