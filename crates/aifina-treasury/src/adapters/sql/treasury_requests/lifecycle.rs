use super::super::helpers::{
    ID_CHUNK, Row, bind_ids, encode, field, inaccessible, invalid, optional_row, parsed,
    query_text_rows,
};
use super::{
    AUTHORIZATION, Audit, BATCH, CANCEL, SETTLE, TreasurySqlHost, budget, governance, identity,
    persist_audit, preflight,
};
use crate::{
    bdds_guard::BddsBudgetGuard,
    payment_request::{PaymentRequestDraft, PaymentRequestService},
    treasury_commands::{BatchCandidate, TreasuryCommand},
};
use aifina_authz::SodExecutionContext;
use aifina_core::{Money, PaymentId, ProblemDetails, TenantCtx};
use aifina_ports::BankStatementEntryStatus;
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const REQUEST_FIELDS: &str = "p.id AS request_id,p.limit_id,p.payer_account_id,p.payee_id,
    p.initiator_principal_id,p.payee_account,p.currency_code AS request_currency,p.earmarked_contract,
    p.planned_day,CAST(p.statutory_priority_21 AS TEXT) AS priority,CAST(p.priority_bucket AS TEXT) AS bucket,
    CAST(p.amount_minor AS TEXT) AS amount,p.state,p.settled_rows_jcs";

pub(super) async fn load(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    request_id: &PaymentId,
) -> Result<(PaymentRequestService, BddsBudgetGuard, Option<String>), ProblemDetails> {
    let id = request_id.as_str();
    let org = ctx.org_id.as_str();
    let line = optional_row(
        db,
        "SELECT limit_id FROM trs_payment_request WHERE org_id=$1 AND id=$2",
        vec![org.into(), id.into()],
    )
    .await?
    .map(|r| r.to_text_map())
    .ok_or_else(inaccessible)?;
    let line_id = field(&line, "limit_id")?;
    db.lock_budget(org, line_id).await?;
    let mut args = budget::scope_args(ctx);
    args.extend([id.into(), line_id.into()]);
    let sql = request_projection(
        "i.form_jcs",
        "LEFT JOIN trs_payment_instruction i ON i.org_id=p.org_id AND i.id=p.id
        WHERE p.org_id=$1 AND p.id=$4 AND p.limit_id=$5",
    );
    let mut row = optional_row(db, &sql, args)
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(inaccessible)?;
    let budget = budget::guard(ctx, &row)?;
    Ok((
        restore(ctx, request_id, &row)?,
        budget,
        row.remove("form_jcs"),
    ))
}

fn request_projection(fields: &str, tail: &str) -> String {
    format!(
        "{}, balances AS ({}) SELECT b.*, {REQUEST_FIELDS}, {fields}
        FROM trs_payment_request p JOIN balances b ON b.org_id=p.org_id AND b.id=p.limit_id {tail}",
        budget::VISIBLE,
        budget::BALANCES
    )
}

fn restore(
    ctx: &TenantCtx,
    request_id: &PaymentId,
    row: &Row,
) -> Result<PaymentRequestService, ProblemDetails> {
    let d = PaymentRequestDraft {
        org_id: ctx.org_id.clone(),
        id: request_id.clone(),
        limit_id: parsed(row, "limit_id")?,
        initiator: parsed(row, "initiator_principal_id")?,
        payer_account_id: parsed(row, "payer_account_id")?,
        payee_id: parsed(row, "payee_id")?,
        payee_account: field(row, "payee_account")?.into(),
        earmarked_contract: row
            .get("earmarked_contract")
            .map(|s| s.parse())
            .transpose()
            .map_err(invalid)?,
        planned_day: parsed(row, "planned_day")?,
        statutory_priority_21: parsed(row, "priority")?,
        priority_bucket: parsed(row, "bucket")?,
        amount: Money::new(parsed(row, "amount")?, parsed(row, "request_currency")?)
            .map_err(invalid)?,
    };

    let state = serde_json::from_value(json!(field(row, "state")?)).map_err(invalid)?;
    let settled = serde_json::from_str(field(row, "settled_rows_jcs")?).map_err(invalid)?;
    PaymentRequestService::restore(d, state, settled)
}

pub(super) async fn apply(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let cmd: TreasuryCommand = serde_json::from_str(raw).map_err(invalid)?;
    let (id, statement, cancel_reason) = match (key, cmd) {
        (CANCEL, TreasuryCommand::Cancel { id, reason }) => (id, None, reason),
        (SETTLE, TreasuryCommand::Settle { id, statement_id }) => (id, Some(statement_id), None),
        _ => return Err(invalid("Treasury command key and operation disagree")),
    };
    let org = ctx.org_id.as_str();
    db.lock_entity(org, id.as_str()).await?;
    let (mut req, mut budget, _) = load(db, ctx, &id).await?;
    let mut settled_ref = None;
    let mut settle_delta_minor: i64 = 0;
    let mut counter_after: Option<(Money, Money, Money)> = None;
    if let Some(tx) = statement {
        db.lock_entity(org, tx.as_str()).await?;
        let rows = query_text_rows(
            db,
            "SELECT id FROM trs_payment_request WHERE org_id=$1 AND id<>$2 AND replace(settled_rows_jcs,$3,'')<>settled_rows_jcs",
            vec![org.into(), id.as_str().into(), encode(&tx)?.into()],
        )
        .await?;
        if !rows.is_empty() {
            return Err(invalid("Statement debit already allocated"));
        }
        let movement = db
            .load_statement_row(ctx, &tx)
            .await?
            .ok_or_else(inaccessible)?;
        let order_row = optional_row(
            db,
            "SELECT order_jcs,state,external_draft_id,account_id,payee_party_id,payee_account,currency_code,CAST(amount_minor AS TEXT) AS amount_minor FROM bnk_payment_order_58n WHERE org_id=$1 AND id=$2",
            vec![org.into(), id.as_str().into()],
        )
        .await?
        .map(|r| r.to_text_map())
        .ok_or_else(inaccessible)?;
        let order = db.validate_payment_order(
            &serde_json::from_str(field(&order_row, "order_jcs")?).map_err(invalid)?,
        )?;
        let external_ref = movement.entry.external_entry_id.as_str();
        let matches_order_ref = !movement.entry.provider_tx_id_mutable
            && !external_ref.is_empty()
            && (external_ref == id.as_str()
                || order_row
                    .get("external_draft_id")
                    .map(String::as_str)
                    .is_some_and(|ext| !ext.is_empty() && external_ref == ext));
        let matches_terms = field(&order_row, "state")? == "EXPORTED_FOR_HUMAN_SIGN_IN_BANK"
            && field(&order_row, "account_id")? == req.draft().payer_account_id.as_str()
            && field(&order_row, "payee_party_id")? == req.draft().payee_id.as_str()
            && field(&order_row, "payee_account")? == req.draft().payee_account
            && field(&order_row, "currency_code")? == req.draft().amount.currency.as_str()
            && parsed::<i64>(&order_row, "amount_minor")? == req.draft().amount.minor
            && movement.entry.booking_date >= order.document_date;
        if movement.expired
            || movement.entry.status != BankStatementEntryStatus::PostedSettled
            || movement.entry.counterparty_inn != order.payee_inn
            || !matches_order_ref
            || !matches_terms
        {
            return Err(invalid(
                "Expected a settled debit to the approved beneficiary",
            ));
        }
        let paid_before = req.paid();
        req.settle(&mut budget, &movement)?;
        settle_delta_minor = req
            .paid()
            .minor
            .checked_sub(paid_before.minor)
            .ok_or_else(|| invalid("Settlement delta underflow"))?;
        counter_after = settle_dual_counter(
            db,
            org,
            req.draft().limit_id.as_str(),
            req.draft().amount.currency,
            settle_delta_minor,
            now,
        )
        .await?;
        settled_ref = Some(tx);
    } else {
        let in_flight = query_text_rows(
            db,
            "SELECT id FROM bnk_payment_order_58n WHERE org_id=$1 AND id=$2 AND state<>'DRAFT'",
            vec![org.into(), id.as_str().into()],
        )
        .await?;
        if !in_flight.is_empty() {
            return Err(invalid("Bank submission already started"));
        }
        req.cancel(&mut budget)?;
    }
    let (reserved, consumed) = budget.balances();
    let state = json!(req.state());
    if settled_ref.is_none() || settle_delta_minor > 0 {
        if db
            .execute(
                "UPDATE trs_bdds_limit SET reserved_minor=$3,consumed_minor=$4 WHERE org_id=$1 AND id=$2",
                vec![
                    org.into(),
                    req.draft().limit_id.as_str().into(),
                    reserved.minor.into(),
                    consumed.minor.into(),
                ],
            )
            .await?
            != 1
        {
            return Err(inaccessible());
        }
        if db
            .execute(
                "UPDATE trs_payment_request SET state=$3,paid_minor=$4,settled_rows_jcs=$5,bec_quarantine_hold=0 WHERE org_id=$1 AND id=$2",
                vec![
                    org.into(),
                    id.as_str().into(),
                    state.as_str().ok_or_else(|| invalid("Invalid state"))?.into(),
                    req.paid().minor.into(),
                    encode(req.settled_rows())?.into(),
                ],
            )
            .await?
            != 1
        {
            return Err(inaccessible());
        }
    }
    if let Some(reason) = cancel_reason.as_deref() {
        let mut audit = Audit::default();
        audit.0.push(aifina_authz::SodAuditRecord {
            org_id: ctx.org_id.clone(),
            principal_id: identity(ctx)?.to_string(),
            action: CANCEL.to_owned(),
            severity: "info".to_owned(),
            rule_code: "BUDGET_CANCEL".to_owned(),
            object_id: id.to_string(),
            reason: reason.to_owned(),
        });
        persist_audit(db, ctx, audit, now).await?;
        return encode(&json!({
            "aggregateId": id,
            "status": state,
            "paid": req.paid(),
            "reservedAfter": reserved,
            "reason": reason
        }));
    }
    if let Some((req_res, exec_res, executed)) = counter_after {
        let outstanding = req
            .draft()
            .amount
            .checked_sub(req.paid())
            .map_err(invalid)?;
        return encode(&json!({
            "aggregateId": id,
            "status": state,
            "paid": req.paid(),
            "outstanding": outstanding,
            "statementRef": settled_ref,
            "replayed": settle_delta_minor == 0,
            "requestReserved": req_res,
            "executionReserved": exec_res,
            "executed": executed
        }));
    }
    encode(&json!({"aggregateId":id,"status":state,"paid":req.paid()}))
}

async fn settle_dual_counter(
    db: &mut impl TreasurySqlHost,
    org: &str,
    limit_id: &str,
    currency: aifina_core::CurrencyCode,
    delta_minor: i64,
    now: i64,
) -> Result<Option<(Money, Money, Money)>, ProblemDetails> {
    if !db.has_budget_counter_table().await? {
        return Ok(None);
    }
    let Some(row) = optional_row(
        db,
        "SELECT currency_code, split_status,
         CAST(request_reserved_minor AS TEXT) AS request_reserved_minor,
         CAST(execution_reserved_minor AS TEXT) AS execution_reserved_minor,
         CAST(executed_minor AS TEXT) AS executed_minor
         FROM trs_budget_counter WHERE org_id=$1 AND id=$2",
        vec![org.into(), limit_id.into()],
    )
    .await?
    .map(|r| r.to_text_map()) else {
        return Ok(None);
    };
    if row.get("split_status").map(String::as_str) == Some("UNSPLIT_LEGACY_HOLD") {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_unsplit_legacy_hold",
            "Budget line has unsplit legacy reserve and cannot settle split counters",
        )
        .with_status(409));
    }
    if row.get("currency_code").map(String::as_str) != Some(currency.as_str()) {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_currency_mismatch",
            "Budget counter currency does not match payment request currency",
        )
        .with_status(422));
    }
    let req_res = parsed::<i64>(&row, "request_reserved_minor")?;
    let exec_res = parsed::<i64>(&row, "execution_reserved_minor")?;
    let executed = parsed::<i64>(&row, "executed_minor")?;
    if delta_minor == 0 {
        return Ok(Some((
            Money::new(req_res, currency).map_err(invalid)?,
            Money::new(exec_res, currency).map_err(invalid)?,
            Money::new(executed, currency).map_err(invalid)?,
        )));
    }
    if delta_minor > req_res {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_reserve_insufficient",
            "Settlement exceeds request reserved balance",
        )
        .with_status(409));
    }
    if delta_minor > exec_res {
        return Err(ProblemDetails::from_code(
            "aifina.treasury.budget_reserve_insufficient",
            "Settlement exceeds execution reserved balance",
        )
        .with_status(409));
    }
    let next_req = req_res
        .checked_sub(delta_minor)
        .ok_or_else(|| invalid("Request reserve underflow"))?;
    let next_exec = exec_res
        .checked_sub(delta_minor)
        .ok_or_else(|| invalid("Execution reserve underflow"))?;
    let next_executed = executed
        .checked_add(delta_minor)
        .ok_or_else(|| invalid("Executed balance overflow"))?;
    if db
        .execute(
            "UPDATE trs_budget_counter SET request_reserved_minor=$3, execution_reserved_minor=$4, executed_minor=$5, updated_at_ms=$6 WHERE org_id=$1 AND id=$2",
            vec![
                org.into(),
                limit_id.into(),
                next_req.into(),
                next_exec.into(),
                next_executed.into(),
                now.into(),
            ],
        )
        .await?
        != 1
    {
        return Err(inaccessible());
    }
    Ok(Some((
        Money::new(next_req, currency).map_err(invalid)?,
        Money::new(next_exec, currency).map_err(invalid)?,
        Money::new(next_executed, currency).map_err(invalid)?,
    )))
}

pub(super) async fn batch(
    db: &mut impl TreasurySqlHost,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let TreasuryCommand::BatchBuildPaymentOrders(batch) =
        serde_json::from_str(raw).map_err(invalid)?
    else {
        return Err(invalid("Expected batch command"));
    };
    let first = batch
        .request_ids
        .first()
        .ok_or_else(|| invalid("Empty batch"))?;
    let org = ctx.org_id.as_str();
    let mut limits = BTreeSet::new();
    for chunk in batch.request_ids.chunks(ID_CHUNK) {
        let mut args = vec![org.into()];
        let distinct: BTreeSet<_> = chunk.iter().map(|id| id.as_str()).collect();
        let count = distinct.len();
        let ids = bind_ids(&mut args, distinct.into_iter());
        let sql =
            format!("SELECT limit_id FROM trs_payment_request WHERE org_id=$1 AND id IN ({ids})");
        let rows = query_text_rows(db, &sql, args).await?;
        if rows.len() != count {
            return Err(aifina_core::problem_from_code(
                "aifina.auth.tax_hygiene_cross_inn_ban",
                "All orders must belong to the same payer",
            ));
        }
        for r in rows {
            limits.insert(field(&r, "limit_id")?.to_owned());
        }
    }
    for limit in &limits {
        db.lock_budget(org, limit).await?;
    }
    let inn = query_text_rows(
        db,
        "SELECT i.value FROM core_organization o JOIN party_identifier i ON i.org_id=o.id AND i.party_id=o.self_party_id
         JOIN party_identifier_scheme s ON s.id=i.scheme_id WHERE o.id=$1 AND s.scheme_key=$3 AND i.superseded_at IS NULL AND i.valid_from<=$2 AND (i.valid_to IS NULL OR i.valid_to>$2)",
        vec![org.into(), now.into(), db.payer_identifier_scheme().into()],
    )
    .await?;
    let [payer] = inn.as_slice() else {
        return Err(invalid("Expected one current payer identifier"));
    };
    let mut requests = Vec::with_capacity(batch.request_ids.len());
    let principal = identity(ctx);
    for chunk in batch.request_ids.chunks(ID_CHUNK) {
        let mut args = budget::scope_args(ctx);
        args.push(principal.as_ref().map_or("", |id| id.as_str()).into());
        let ids = bind_ids(&mut args, chunk.iter().map(|id| id.as_str()));
        let sql = request_projection(
            "o.order_jcs,a.person",
            &format!(
                "LEFT JOIN bnk_payment_order_58n o ON o.org_id=p.org_id AND o.id=p.id AND o.state='DRAFT'
                LEFT JOIN (SELECT DISTINCT object_id,coalesce(initiator_user_id,actor_id) AS person
                    FROM sys_audit_record WHERE org_id=$1 AND object_id IN ({ids})
                    AND action IN ('payroll.run.calculate','payroll.run.post') AND coalesce(initiator_user_id,actor_id)=$4
                ) a ON a.object_id=p.id
                WHERE p.org_id=$1 AND p.id IN ({ids})"
            ),
        );
        let rows = query_text_rows(db, &sql, args).await?;
        let by_id: BTreeMap<_, _> = rows
            .iter()
            .map(|r| Ok((field(r, "request_id")?, r)))
            .collect::<Result<_, ProblemDetails>>()?;
        for id in chunk {
            let row = *by_id.get(id.as_str()).ok_or_else(inaccessible)?;
            if !limits.contains(field(row, "limit_id")?) {
                return Err(inaccessible());
            }
            budget::guard(ctx, row)?;
            let req = restore(ctx, id, row)?;
            let form = serde_json::from_str(row.get("order_jcs").ok_or_else(inaccessible)?)
                .map_err(invalid)?;
            let held = preflight(db, ctx, req.draft(), &form, now)?;
            if req.paid().minor != 0 {
                return Err(invalid("Original draft exceeds remaining commitment"));
            }
            let payroll = AUTHORIZATION
                .try_with(|a| a.payroll_preparers.get(id.as_str()).cloned())
                .ok()
                .flatten();
            let payroll = match payroll {
                Some(person) => Some(person),
                None => {
                    principal.as_ref().map_err(Clone::clone)?;
                    row.get("person")
                        .map(|s| s.parse())
                        .transpose()
                        .map_err(invalid)?
                }
            };
            requests.push((req, held, payroll));
        }
    }
    let inn = field(payer, "value")?;
    let candidates = requests
        .iter()
        .map(|(req, held, payroll)| BatchCandidate {
            request: req,
            payer_inn: inn,
            bec_quarantine_hold: *held,
            payroll_preparer: payroll.as_ref(),
        })
        .collect::<Vec<_>>();
    let principal = principal?;
    let mut sod = SodExecutionContext::new(
        ctx.org_id.clone(),
        principal.to_string(),
        BATCH,
        "trs_payment_request",
        first.as_str(),
        now / 1000,
    );
    let mut engine = governance(db, ctx, &mut sod).await?;
    let mut audit = Audit::default();
    let orders = batch.build(&candidates, &mut engine, &sod, &mut audit)?;
    persist_audit(db, ctx, audit, now).await?;
    encode(&json!({"aggregateId":first,"orders":orders}))
}
