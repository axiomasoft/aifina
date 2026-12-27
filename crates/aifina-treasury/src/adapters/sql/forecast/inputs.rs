use super::super::helpers::{Row, field, invalid, query_text_rows};
use super::{ForecastTaxRules, completeness, number};
use crate::{
    forecast::{
        CashGapForecastQuery, ForecastInputs,
        b2c_projector::PendingSettlement,
        free_cash_b0::CashPosition,
        tax_piggy_bank::{OutflowKind, ScheduledOutflow},
    },
    payment_calendar::AccountRestriction,
    payment_request::PaymentRequestState,
};
use aifina_core::{Money, ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;
use std::collections::BTreeMap;

pub(crate) async fn load(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
) -> Result<ForecastInputs, ProblemDetails> {
    let (inputs, _report) =
        load_with_completeness(db, ctx, q, bank_ledger_account, rules, true, &[], &[]).await?;
    Ok(inputs)
}

#[expect(
    clippy::too_many_arguments,
    reason = "single SQL read evaluates completeness, import permission, undated outflows and profile integrations together"
)]
pub(crate) async fn load_with_completeness(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
    can_import: bool,
    undated_outflow_ids: &[String],
    optional_checks: &[completeness::OptionalIntegrationCheck],
) -> Result<(ForecastInputs, completeness::CompletenessReport), ProblemDetails> {
    let facts = fetch_fact_rows(db, ctx, q, bank_ledger_account, rules).await?;
    let mut status_rows: Vec<Row> = Vec::new();
    let mut source_states: BTreeMap<String, Vec<completeness::SourceCompletenessEntry>> =
        BTreeMap::new();
    let mut deferred_rows: Vec<Row> = Vec::with_capacity(facts.len());
    for row in facts {
        if row.get("kind").map(String::as_str) == Some("source_status") {
            let entry = completeness::parse_source_status_row(&row)?;
            if entry.kind == completeness::SourceKind::BankAccount {
                source_states
                    .entry(entry.source_id.clone())
                    .or_default()
                    .push(entry);
            }
            status_rows.push(row);
        } else {
            deferred_rows.push(row);
        }
    }
    let report = completeness::evaluate_completeness(
        q.as_of_day,
        q.currency,
        can_import,
        &status_rows,
        undated_outflow_ids,
        optional_checks,
    )?;
    let has_no_accounts = report
        .sources
        .iter()
        .any(|e| e.state == completeness::SourceState::NoAccounts);
    let has_any_bank_account = report
        .sources
        .iter()
        .any(|e| e.kind == completeness::SourceKind::BankAccount);
    if has_no_accounts || !has_any_bank_account {
        return Err(completeness::no_accounts_error(&report));
    }
    let mut inputs = ForecastInputs {
        org_id: ctx.org_id.clone(),
        as_of_day: q.as_of_day,
        accounts: Vec::new(),
        ens_credit: Money::zero(q.currency),
        outflows: Vec::new(),
        receivables: Vec::new(),
        acquiring: Default::default(),
        calendar: Default::default(),
        cover_options: Vec::new(),
    };
    let mut injury_payments = Vec::new();
    for row in deferred_rows {
        let kind = field(&row, "kind")?;
        let amount = || Money::new(number(&row, "amount")?, q.currency).map_err(invalid);
        let id = || field(&row, "id")?.parse().map_err(invalid);
        let day = || field(&row, "tag")?.parse().map_err(invalid);
        match kind {
            "jurisdiction" => (),
            "injury" => injury_payments.push(ScheduledOutflow {
                source_id: id()?,
                due_day: day()?,
                outstanding: amount()?,
                kind: OutflowKind::Payroll,
            }),
            "cash" => {
                let acct_entries = row
                    .get("id")
                    .and_then(|acct_id| source_states.get(acct_id))
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let has_blocking_status = acct_entries
                    .iter()
                    .any(|e| completeness::is_blocking_account_state(e.state));
                if row.get("status").map(String::as_str) != Some("RECONCILED")
                    || has_blocking_status
                {
                    return Err(completeness::account_error(acct_entries));
                }
                let code = field(&row, "tag")?;
                let operating = ["51", "52", "55.09"].iter().any(|root| {
                    code == *root || code.strip_prefix(root).is_some_and(|s| s.starts_with('.'))
                });
                let restriction = if let Some(contract) = row.get("igk_contract_id") {
                    AccountRestriction::Earmarked(contract.parse().map_err(invalid)?)
                } else if let Some(maturity) = row.get("maturity") {
                    AccountRestriction::IrrevocableDeposit(maturity.parse().map_err(invalid)?)
                } else {
                    AccountRestriction::Operating
                };
                let settled = amount()?;
                let (balance, frozen) =
                    if operating && matches!(restriction, AccountRestriction::Operating) {
                        super::terms::available(&row, settled, number(&row, "held")?)?
                    } else {
                        (settled, Money::zero(q.currency))
                    };
                inputs.accounts.push(CashPosition {
                    account_id: id()?,
                    ledger_code: code.into(),
                    fin_cash_scope: operating,
                    restriction,
                    balance,
                    frozen,
                });
            }
            "invoice" => {
                let (invoice, offer) = super::terms::invoice(&row, amount()?)?;
                inputs.receivables.push(invoice);
                inputs.cover_options.extend(offer);
            }
            "payroll" => inputs
                .outflows
                .extend(super::terms::payroll(&row, q.currency)?),
            "day" => {
                if inputs
                    .calendar
                    .overrides
                    .insert(day()?, rules.is_working(field(&row, "status")?)?)
                    .is_some()
                {
                    return Err(invalid("Ambiguous statutory calendar date"));
                }
            }
            "credit" => {
                inputs.ens_credit =
                    Money::new(number(&row, "amount")?.max(0), q.currency).map_err(invalid)?
            }
            "tax" | "request" | "installment" => {
                let (kind, outstanding) = match kind {
                    "tax" => (
                        OutflowKind::EnsTax,
                        rules.outstanding_tax(amount()?, number(&row, "held")?)?,
                    ),
                    "installment" => (OutflowKind::Contract, amount()?),
                    _ => (
                        OutflowKind::Request(if field(&row, "status")? == "PARTIALLY_PAID" {
                            PaymentRequestState::PartiallyPaid
                        } else {
                            PaymentRequestState::ApprovedInCalendar
                        }),
                        amount()?,
                    ),
                };
                inputs.outflows.push(ScheduledOutflow {
                    source_id: id()?,
                    due_day: day()?,
                    outstanding,
                    kind,
                });
            }
            "sales" => {
                inputs.acquiring.daily_sales.insert(day()?, amount()?);
            }
            "clearing" => inputs.acquiring.clearing.push(PendingSettlement {
                source_id: id()?,
                value_day: day()?,
                net: amount()?,
            }),
            _ => return Err(invalid("Unknown forecast source")),
        }
    }
    if inputs.accounts.is_empty() {
        return Err(completeness::no_accounts_error(&report));
    }
    for row in &inputs.outflows {
        if row.kind == OutflowKind::EnsTax {
            rules.verify_due(&inputs.calendar, first_day(q)?, horizon_end(q)?, row)?;
        }
    }
    for mut payment in injury_payments {
        rules.verify_due(&inputs.calendar, first_day(q)?, horizon_end(q)?, &payment)?;
        payment.due_day = inputs
            .calendar
            .payment_workday(first_day(q)?.max(payment.due_day))?;
        inputs.outflows.push(payment);
    }
    Ok((inputs, report))
}

fn first_day(q: &CashGapForecastQuery) -> Result<aifina_core::BusinessDate, ProblemDetails> {
    q.as_of_day.checked_add_days(1).map_err(invalid)
}

fn horizon_end(q: &CashGapForecastQuery) -> Result<aifina_core::BusinessDate, ProblemDetails> {
    q.as_of_day
        .checked_add_days(q.horizon_days.into())
        .map_err(invalid)
}

pub(super) async fn fetch_fact_rows(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    q: &CashGapForecastQuery,
    bank_ledger_account: &str,
    rules: &dyn ForecastTaxRules,
) -> Result<Vec<Row>, ProblemDetails> {
    let end = horizon_end(q)?;
    let first = first_day(q)?;
    let history = q.as_of_day.checked_add_days(-55).map_err(invalid)?;
    let sql =
        include_str!("inputs.sql").replace("/* mapped ledger account */", bank_ledger_account);
    let facts = query_text_rows(
        db,
        &sql,
        vec![
            ctx.org_id.as_str().into(),
            ctx.tenant_id.as_str().into(),
            q.currency.as_str().into(),
            q.as_of_day.to_string().into(),
            end.to_string().into(),
            history.to_string().into(),
            first.to_utc_midnight_ms().map_err(invalid)?.into(),
            rules.jurisdiction().into(),
        ],
    )
    .await?;
    if !facts.iter().any(|r| {
        r.get("kind").is_some_and(|k| k == "jurisdiction")
            && r.get("status").is_some_and(|s| s == rules.jurisdiction())
    }) {
        return Err(invalid(format!(
            "Expected an organization in the installed {} treasury jurisdiction",
            rules.jurisdiction()
        )));
    }
    Ok(facts)
}
