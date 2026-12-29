//! Only scoped, approved outstanding payments enter calendar cells.
use super::super::helpers::{encode, field, inaccessible, invalid, money, query_text_rows};
use super::{
    BINDING, DEFERRAL_LOOKUP, HISTORY, LIMITS, PLAN_FACT, budget, budget_plan_fact, budget_publish,
    deferral,
};
use crate::{
    payment_calendar::{
        AccountDay, AccountRestriction, CalendarCell, CalendarMovement,
        PaymentCalendarMatrixService,
    },
    payment_request::PaymentRequestDraft,
};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx,
};
use aifina_ports::DualDbSqlTx;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub(super) async fn check_funding_account(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    d: &PaymentRequestDraft,
) -> Result<(), ProblemDetails> {
    let rows = query_text_rows(
        db,
        "SELECT c.igk_contract_id, (SELECT MAX(f.maturity_day) FROM trs_financial_contract f WHERE f.org_id=b.org_id AND f.account_id=b.id AND f.contract_kind='DEPOSIT_IRREVOCABLE' AND f.start_day<=$3) AS maturity
         FROM bnk_account b JOIN bnk_connection c ON c.org_id=b.org_id AND c.id=b.connection_id WHERE b.org_id=$1 AND b.id=$2",
        vec![
            ctx.org_id.as_str().into(),
            d.payer_account_id.as_str().into(),
            d.planned_day.to_string().into(),
        ],
    )
    .await?;
    let r = rows.first().ok_or_else(inaccessible)?;
    if let Some(contract) = r.get("igk_contract_id") {
        AccountRestriction::Earmarked(contract.parse().map_err(invalid)?)
            .check_debit(d.planned_day, d.earmarked_contract.as_ref())?;
    }
    if let Some(day) = r.get("maturity") {
        AccountRestriction::IrrevocableDeposit(day.parse().map_err(invalid)?)
            .check_debit(d.planned_day, None)?;
    }
    Ok(())
}

/// Query treasury payment calendar, binding, or BDDS limits.
pub async fn query(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    key: &str,
    filters: &str,
) -> Result<String, ProblemDetails> {
    db.verify_org(ctx).await?;
    let args = budget::scope_args(ctx);
    if key == BINDING {
        #[derive(Deserialize)]
        struct Target {
            id: PaymentId,
        }
        let target: Target = serde_json::from_str(filters).map_err(invalid)?;
        let sql = format!(
            "{} SELECT p.payee_account,p.currency_code,CAST(p.amount_minor AS TEXT) AS amount FROM trs_payment_request p JOIN visible v ON v.org_id=p.org_id AND v.id=p.limit_id WHERE p.id=$4",
            budget::VISIBLE
        );
        let mut args = args;
        args.push(target.id.as_str().into());
        let r = query_text_rows(db, &sql, args)
            .await?
            .pop()
            .ok_or_else(inaccessible)?;
        return encode(
            &json!({"bankAccount":field(&r,"payee_account")?,"amount":money(&r,"amount")?}),
        );
    }
    if key == HISTORY {
        return budget_publish::history(db, ctx, filters).await;
    }
    if key == PLAN_FACT {
        return budget_plan_fact::evaluate(db, ctx, filters).await;
    }
    if key == DEFERRAL_LOOKUP {
        return deferral::lookup(db, ctx, filters).await;
    }
    if key == LIMITS {
        let sql = format!(
            "{} {} ORDER BY v.period_month,v.direction_id,v.article_id,l.id",
            budget::VISIBLE,
            budget::BALANCES
        );
        let mut lines = Vec::new();
        for r in query_text_rows(db, &sql, args).await? {
            lines.push(json!({"id":r["id"],"articleId":r["article_id"],"directionId":r["direction_id"],"periodMonth":r["period_month"],"policy":r["policy"],
                "limit":money(&r,"ceiling")?,"reserved":money(&r,"reserved")?,"consumed":money(&r,"consumed")?}));
        }
        return encode(&lines);
    }
    let sql = format!(
        "{} SELECT p.id,p.planned_day,p.payer_account_id,p.currency_code,
        CAST(p.amount_minor AS TEXT) AS total_amount,
        CAST(p.paid_minor AS TEXT) AS paid_amount,
        CAST(p.amount_minor-p.paid_minor AS TEXT) AS outstanding,
        p.payee_account,p.state,p.settled_rows_jcs,
        CAST(p.statutory_priority_21 AS TEXT) AS priority,CAST(p.priority_bucket AS TEXT) AS bucket,p.earmarked_contract,c.igk_contract_id,
        CAST(b.opening_minor AS TEXT) AS opening,
        o.state AS order_state,o.purpose_24 AS order_purpose,o.order_jcs
        FROM trs_payment_request p JOIN visible v ON v.org_id=p.org_id AND v.id=p.limit_id
        JOIN bnk_account a ON a.org_id=p.org_id AND a.id=p.payer_account_id
        JOIN bnk_connection c ON c.org_id=a.org_id AND c.id=a.connection_id
        LEFT JOIN bnk_daily_balance b ON b.org_id=p.org_id AND b.account_id=a.id AND b.balance_date=p.planned_day AND b.currency_code=p.currency_code AND $3 AND $2='*'
        LEFT JOIN bnk_payment_order_58n o ON o.org_id=p.org_id AND o.id=p.id
        WHERE p.state IN ('APPROVED_IN_CALENDAR','PARTIALLY_PAID') AND p.bec_quarantine_hold=0",
        budget::VISIBLE
    );
    let mut cells = BTreeMap::new();
    let mut known_openings = std::collections::BTreeSet::new();
    let mut req_meta = BTreeMap::<String, serde_json::Value>::new();
    for row in query_text_rows(db, &sql, args).await? {
        let req_id_raw = field(&row, "id")?;
        let req_id: PrefixedUlid = req_id_raw.parse().map_err(invalid)?;
        let amount = money(&row, "outstanding")?;
        let total_amount = money(&row, "total_amount")?;
        let paid_amount = money(&row, "paid_amount")?;
        let order_state = row.get("order_state").map(String::as_str).unwrap_or("");
        let order_jcs = row.get("order_jcs").map(String::as_str);
        let payee_inn = order_jcs
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|v| {
                v.get("payeeInn")
                    .or_else(|| v.get("order").and_then(|o| o.get("payeeInn")))
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned)
            })
            .unwrap_or_default();
        let basis_kind = if !order_state.is_empty() {
            "PAYMENT_ORDER"
        } else {
            ""
        };
        let title = row
            .get("order_purpose")
            .filter(|s| !s.trim().is_empty())
            .map(String::as_str)
            .unwrap_or(req_id.as_str());
        let allocated_tx_ids: Vec<String> = row
            .get("settled_rows_jcs")
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, serde_json::Value>>(raw).ok())
            .map(|m| m.into_keys().collect())
            .unwrap_or_default();
        let version = 1_usize.saturating_add(allocated_tx_ids.len());
        req_meta.insert(
            req_id.as_str().to_owned(),
            json!({
                "id": req_id,
                "amount": amount,
                "totalAmount": total_amount,
                "paid": paid_amount,
                "usedAmount": paid_amount,
                "reserveRemaining": amount,
                "state": field(&row, "state")?,
                "title": title,
                "basisKind": basis_kind,
                "payeeInn": payee_inn,
                "payeeAccount": field(&row, "payee_account")?,
                "orderState": order_state,
                "allocatedTxIds": allocated_tx_ids,
                "version": version,
            }),
        );
        let key = CalendarCell {
            day: BusinessDate::parse(field(&row, "planned_day")?).map_err(invalid)?,
            org_id: ctx.org_id.clone(),
            bnk_account_id: field(&row, "payer_account_id")?.parse().map_err(invalid)?,
        };
        let zero = Money::zero(amount.currency);
        let opening = if row.contains_key("opening") {
            known_openings.insert(key.clone());
            money(&row, "opening")?
        } else {
            zero
        };
        let restriction = if let Some(contract) = row.get("igk_contract_id") {
            AccountRestriction::Earmarked(contract.parse().map_err(invalid)?)
        } else {
            AccountRestriction::Operating
        };
        cells
            .entry(key)
            .or_insert_with(|| AccountDay {
                opening,
                restriction,
                movements: Vec::new(),
            })
            .movements
            .push(CalendarMovement {
                id: req_id,
                statutory_priority_21: field(&row, "priority")?.parse().map_err(invalid)?,
                priority_bucket: field(&row, "bucket")?.parse().map_err(invalid)?,
                cash: zero.checked_sub(amount).map_err(invalid)?,
                earmarked_contract: row
                    .get("earmarked_contract")
                    .map(|v| v.parse())
                    .transpose()
                    .map_err(invalid)?,
            });
    }
    let calendar = PaymentCalendarMatrixService::project(cells)?;
    let mut result = Vec::new();
    for (key, day) in calendar.cells {
        let closing = calendar.closing[&key];
        let outflow = day.opening.checked_sub(closing).map_err(invalid)?;
        let mut requests = Vec::new();
        for m in day.movements {
            let amount = Money::zero(m.cash.currency)
                .checked_sub(m.cash)
                .map_err(invalid)?;
            let mut item = req_meta
                .remove(m.id.as_str())
                .unwrap_or_else(|| json!({"id": m.id, "amount": amount}));
            if let Some(obj) = item.as_object_mut() {
                obj.insert("amount".into(), json!(amount));
                obj.insert("reserveRemaining".into(), json!(amount));
            }
            requests.push(item);
        }
        let mut cell = json!({"day":key.day,"orgId":key.org_id,"accountId":key.bnk_account_id,"outflow":outflow,"requests":requests});
        if known_openings.contains(&key) {
            cell["closing"] = json!(closing);
            cell["localAccountGap"] = json!(calendar.local_account_gaps.get(&key));
        }
        result.push(cell);
    }
    encode(&result)
}

fn parse_history_entry(action: &str, object_id: &str, raw_reason: &str) -> Option<Value> {
    let parsed: Value = serde_json::from_str(raw_reason).ok()?;
    if !parsed.is_object() {
        return None;
    }
    let outcome = parsed["status"]
        .as_str()
        .or_else(|| parsed["outcome"].as_str())
        .unwrap_or("DRAFT");
    let request_id = parsed["aggregateId"]
        .as_str()
        .or_else(|| parsed["sourceRequestId"].as_str())
        .unwrap_or(object_id);
    let order_state = match &parsed["order"] {
        Value::String(s) => s.as_str(),
        _ => "none",
    };
    let payment_state = parsed["payment"].as_str().unwrap_or("unconfirmed");
    let overrun = parsed
        .get("overAmount")
        .filter(|v| v.is_object())
        .cloned()
        .or_else(|| parsed.get("overrun").filter(|v| v.is_object()).cloned())
        .unwrap_or_else(|| json!({"minor":"0","currency":"RUB"}));
    let reserved_delta = parsed
        .get("reservedDelta")
        .filter(|v| v.is_object())
        .cloned()
        .or_else(|| {
            parsed
                .get("releasedAmount")
                .filter(|v| v.is_object())
                .cloned()
        })
        .unwrap_or_else(|| json!({"minor":"0","currency":"RUB"}));
    Some(json!({
        "attemptKey": parsed["attemptKey"].as_str().unwrap_or_default(),
        "requestId": request_id,
        "action": action,
        "outcome": outcome,
        "budgetRevisionNo": parsed["budgetRevisionNo"].as_i64().unwrap_or(0),
        "policyEpoch": parsed["policyEpoch"].as_u64().unwrap_or(0),
        "actorRole": parsed["actorRole"].as_str().unwrap_or_default(),
        "overrun": overrun,
        "reservedDelta": reserved_delta,
        "intentDigest": parsed["intentDigest"].as_str().unwrap_or_default(),
        "orderState": order_state,
        "paymentState": payment_state,
        "reason": parsed["reason"].as_str().unwrap_or_default(),
        "linkedNewRequestId": parsed["newRequestId"].as_str().unwrap_or_default(),
    }))
}

/// Read-only approval queue and decision history projection across all scoped requests.
/// Includes `DRAFT`, `BEC_HOLD`, `ESCALATED_CFO`, `APPROVED_IN_CALENDAR`, `PARTIALLY_PAID`, and `CANCELLED`.
pub async fn approval_queue(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    _filters: &str,
    has_budget_counter: bool,
    has_audit_table: bool,
) -> Result<String, ProblemDetails> {
    db.verify_org(ctx).await?;
    let rev_select = if has_budget_counter {
        "CAST(c.active_revision_no AS TEXT) AS active_revision_no"
    } else {
        "NULL AS active_revision_no"
    };
    let rev_join = if has_budget_counter {
        "LEFT JOIN trs_budget_counter c ON c.org_id=p.org_id AND c.id=p.limit_id"
    } else {
        ""
    };
    let sql = format!(
        "{} SELECT p.id,p.org_id,p.planned_day,p.limit_id,p.payee_id,
        COALESCE(pt.name, p.payee_id) AS payee_name,
        p.payee_account,p.initiator_principal_id,p.currency_code,
        CAST(p.amount_minor AS TEXT) AS amount,
        CAST(p.paid_minor AS TEXT) AS paid,
        CAST(p.bec_quarantine_hold AS TEXT) AS bec_hold,
        p.state,
        l.currency_code AS limit_currency,
        l.policy,
        CAST(l.limit_minor AS TEXT) AS limit_minor,
        CAST(l.reserved_minor AS TEXT) AS reserved_minor,
        COALESCE(o.state, 'none') AS order_state,
        {rev_select}
        FROM trs_payment_request p
        JOIN visible v ON v.org_id=p.org_id AND v.id=p.limit_id
        JOIN trs_bdds_limit l ON l.org_id=p.org_id AND l.id=p.limit_id
        LEFT JOIN party_party pt ON pt.org_id=p.org_id AND pt.id=p.payee_id
        LEFT JOIN bnk_payment_order_58n o ON o.org_id=p.org_id AND o.id=p.id
        {rev_join}
        ORDER BY p.planned_day, p.id",
        budget::VISIBLE
    );
    let rows = query_text_rows(db, &sql, budget::scope_args(ctx)).await?;
    let mut requests = Vec::with_capacity(rows.len());
    let mut max_active_rev: Option<i64> = None;
    for row in rows {
        let req_currency: CurrencyCode = field(&row, "currency_code")?.parse().map_err(invalid)?;
        let limit_currency: CurrencyCode =
            field(&row, "limit_currency")?.parse().map_err(invalid)?;
        let amount_minor: i64 = field(&row, "amount")?.parse().map_err(invalid)?;
        let limit_minor: i64 = field(&row, "limit_minor")?.parse().map_err(invalid)?;
        let reserved_minor: i64 = field(&row, "reserved_minor")?.parse().map_err(invalid)?;
        let amount = Money::new(amount_minor, req_currency).map_err(invalid)?;
        let limit_amount = Money::new(limit_minor, limit_currency).map_err(invalid)?;
        let reserved_before = Money::new(reserved_minor, limit_currency).map_err(invalid)?;
        let (available_before, overrun_amount) = if req_currency == limit_currency {
            let avail_raw = i128::from(limit_minor) - i128::from(reserved_minor);
            let avail = avail_raw.max(0);
            let over = (i128::from(amount_minor) - avail_raw).max(0);
            let avail_i64 =
                i64::try_from(avail).map_err(|_| invalid("available_before overflows i64"))?;
            let over_i64 =
                i64::try_from(over).map_err(|_| invalid("overrun_amount overflows i64"))?;
            (
                Money::new(avail_i64, limit_currency).map_err(invalid)?,
                Money::new(over_i64, req_currency).map_err(invalid)?,
            )
        } else {
            (Money::zero(limit_currency), Money::zero(req_currency))
        };
        let rev = row
            .get("active_revision_no")
            .and_then(|s| s.parse::<i64>().ok())
            .filter(|v| *v > 0);
        if let Some(r) = rev {
            max_active_rev = Some(max_active_rev.map_or(r, |cur| cur.max(r)));
        }
        let state = field(&row, "state")?;
        let bec_held = row.get("bec_hold").map(String::as_str) == Some("1") || state == "BEC_HOLD";
        let next_approver_role = if state == "ESCALATED_CFO" { "cfo" } else { "" };
        let hold_reason = if bec_held {
            "BEC_ACCOUNT_QUARANTINED"
        } else if state == "ESCALATED_CFO" {
            "BUDGET_LIMIT_EXCEEDED"
        } else {
            ""
        };
        let payment_state = match state {
            "PAID" => "paid",
            "PARTIALLY_PAID" => "partial",
            _ => "unconfirmed",
        };
        requests.push(json!({
            "requestId": field(&row, "id")?,
            "orgId": field(&row, "org_id")?,
            "dayIso": field(&row, "planned_day")?,
            "limitId": field(&row, "limit_id")?,
            "payeeId": field(&row, "payee_id")?,
            "payeeName": field(&row, "payee_name")?,
            "payeeAccount": field(&row, "payee_account")?,
            "payeeVerified": !bec_held,
            "amount": amount,
            "limitAmount": limit_amount,
            "reservedBefore": reserved_before,
            "availableBefore": available_before,
            "overrunAmount": overrun_amount,
            "policy": field(&row, "policy")?,
            "budgetRevisionNo": rev,
            "requestRevisionNo": 1,
            "state": state,
            "initiatorId": field(&row, "initiator_principal_id")?,
            "nextApproverRole": next_approver_role,
            "holdReason": hold_reason,
            "orderState": field(&row, "order_state")?,
            "paymentState": payment_state,
        }));
    }
    let mut history = Vec::new();
    if has_audit_table {
        let audit_rows = query_text_rows(
            db,
            "SELECT action, object_id, reason FROM sys_audit_record
             WHERE org_id=$1 AND action IN (
                 'treasury.payment_request.approve',
                 'treasury.payment_request.reject_escalation',
                 'treasury.payment_request.re_review',
                 'treasury.payment_request.cancel_and_replace',
                 'treasury.payment_request.replace'
             )
             ORDER BY created_at DESC LIMIT 100",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;
        for r in audit_rows {
            if let (Some(action), Some(obj_id), Some(reason)) =
                (r.get("action"), r.get("object_id"), r.get("reason"))
                && let Some(entry) = parse_history_entry(action, obj_id, reason)
            {
                history.push(entry);
            }
        }
    }
    encode(&json!({
        "orgId": ctx.org_id,
        "policyEpoch": ctx.policy_epoch,
        "activeBudgetRevisionNo": max_active_rev,
        "requests": requests,
        "history": history,
    }))
}
