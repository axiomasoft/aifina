use super::*;
use aifina_treasury::bdds_guard::BddsBudgetGuard;

pub(super) async fn load(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    request_id: &PaymentId,
) -> Result<(PaymentRequestService, BddsBudgetGuard, Option<String>), ProblemDetails> {
    let id = request_id.as_str();
    let org = ctx.org_id.as_str();
    let keys = || vec![org.into(), id.into()];
    let line = db
        .rows(
            "SELECT limit_id FROM trs_payment_request WHERE org_id=$1 AND id=$2",
            keys(),
        )
        .await?
        .pop()
        .ok_or_else(inaccessible)?;
    let line_id = field(&line, "limit_id")?;
    let balances = budget::locked(db, ctx, line_id).await?;
    let budget = budget::guard(ctx, &balances)?;
    let row=db.rows("SELECT p.*,i.form_jcs FROM (SELECT id,org_id,payer_account_id,payee_id,initiator_principal_id,payee_account,currency_code,earmarked_contract,planned_day,CAST(statutory_priority_21 AS TEXT) AS priority,CAST(priority_bucket AS TEXT) AS bucket,CAST(amount_minor AS TEXT) AS amount,state,settled_rows_jcs FROM trs_payment_request WHERE org_id=$1 AND id=$2) p
        LEFT JOIN trs_payment_instruction i ON i.org_id=p.org_id AND i.id=p.id",keys()).await?.pop().ok_or_else(inaccessible)?;
    let d = PaymentRequestDraft {
        org_id: ctx.org_id.clone(),
        id: request_id.clone(),
        limit_id: line_id.parse().map_err(invalid)?,
        initiator: field(&row, "initiator_principal_id")?
            .parse()
            .map_err(invalid)?,
        payer_account_id: field(&row, "payer_account_id")?.parse().map_err(invalid)?,
        payee_id: field(&row, "payee_id")?.parse().map_err(invalid)?,
        payee_account: field(&row, "payee_account")?.into(),
        earmarked_contract: row
            .get("earmarked_contract")
            .map(|s| s.parse())
            .transpose()
            .map_err(invalid)?,
        planned_day: field(&row, "planned_day")?.parse().map_err(invalid)?,
        statutory_priority_21: field(&row, "priority")?.parse().map_err(invalid)?,
        priority_bucket: field(&row, "bucket")?.parse().map_err(invalid)?,
        amount: money(&row, "amount")?,
    };

    let state = serde_json::from_value(json!(field(&row, "state")?)).map_err(invalid)?;
    let settled = serde_json::from_str(field(&row, "settled_rows_jcs")?).map_err(invalid)?;
    Ok((
        PaymentRequestService::restore(d, state, settled)?,
        budget,
        row.get("form_jcs").cloned(),
    ))
}

pub(super) async fn apply(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
) -> Result<String, ProblemDetails> {
    use aifina_treasury::treasury_commands::TreasuryCommand;
    let cmd: TreasuryCommand = serde_json::from_str(raw).map_err(invalid)?;
    let (id, statement) = match (key, cmd) {
        (CANCEL, TreasuryCommand::Cancel { id }) => (id, None),
        (SETTLE, TreasuryCommand::Settle { id, statement_id }) => (id, Some(statement_id)),
        _ => return Err(invalid("Treasury command key and operation disagree")),
    };
    let org = ctx.org_id.as_str();
    db.lock(org, id.as_str()).await?;
    let (mut req, mut budget, _) = load(db, ctx, &id).await?;
    if let Some(tx) = statement {
        db.lock(org, tx.as_str()).await?;
        let rows=db.rows("SELECT id FROM trs_payment_request WHERE org_id=$1 AND id<>$2 AND replace(settled_rows_jcs,$3,'')<>settled_rows_jcs",
            vec![org.into(),id.as_str().into(),encode(&tx)?.into()]).await?;
        if !rows.is_empty() {
            return Err(invalid("Statement debit already allocated"));
        }
        let movement = crate::statement::rows::load(
            db,
            ctx,
            "AND id=$2",
            vec![org.into(), tx.as_str().into()],
        )
        .await?
        .pop()
        .ok_or_else(inaccessible)?;
        let order = db
            .rows(
                "SELECT order_jcs FROM bnk_payment_order_58n WHERE org_id=$1 AND id=$2",
                vec![org.into(), id.as_str().into()],
            )
            .await?
            .pop()
            .ok_or_else(inaccessible)?;
        let order = payment_orders::validated_form(
            &serde_json::from_str(field(&order, "order_jcs")?).map_err(invalid)?,
        )?;
        if movement.expired
            || movement.entry.status != aifina_ports::BankStatementEntryStatus::PostedSettled
            || movement.entry.counterparty_inn != order.payee_inn
        {
            return Err(invalid(
                "Expected a settled debit to the approved beneficiary",
            ));
        }
        req.settle(&mut budget, &movement)?;
    } else {
        // A provider may already own the draft. Fence cancellation against its submission.
        let in_flight = db
            .rows(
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
    db.execute(
        "UPDATE trs_bdds_limit SET reserved_minor=$3,consumed_minor=$4 WHERE org_id=$1 AND id=$2",
        vec![
            org.into(),
            req.draft().limit_id.as_str().into(),
            reserved.minor.into(),
            consumed.minor.into(),
        ],
    )
    .await?;
    let state = json!(req.state());
    db.execute("UPDATE trs_payment_request SET state=$3,paid_minor=$4,settled_rows_jcs=$5,bec_quarantine_hold=0 WHERE org_id=$1 AND id=$2",
        vec![org.into(),id.as_str().into(),state.as_str().ok_or_else(||invalid("Invalid state"))?.into(),req.paid().minor.into(),encode(req.settled_rows())?.into()]).await?;
    encode(&json!({"aggregateId":id,"status":state,"paid":req.paid()}))
}

pub(super) async fn batch(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    use aifina_treasury::treasury_commands::{BatchCandidate, TreasuryCommand};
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
    let mut limits = std::collections::BTreeSet::new();
    for id in &batch.request_ids {
        let row = db
            .rows(
                "SELECT limit_id FROM trs_payment_request WHERE org_id=$1 AND id=$2",
                vec![org.into(), id.as_str().into()],
            )
            .await?
            .pop()
            .ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.auth.tax_hygiene_cross_inn_ban",
                    "All orders must belong to the same payer",
                )
            })?;
        limits.insert(field(&row, "limit_id")?.to_owned());
    }
    for limit in limits {
        db.lock_budget(org, &limit).await?;
    }
    let inn=db.rows("SELECT i.value FROM core_organization o JOIN party_identifier i ON i.org_id=o.id AND i.party_id=o.self_party_id
        JOIN party_identifier_scheme s ON s.id=i.scheme_id WHERE o.id=$1 AND s.scheme_key='ru.inn' AND i.superseded_at IS NULL AND i.valid_from<=$2 AND (i.valid_to IS NULL OR i.valid_to>$2)",
        vec![org.into(),now.into()]).await?;
    let [payer] = inn.as_slice() else {
        return Err(invalid("Expected one current payer identifier"));
    };
    let mut requests = Vec::new();

    for id in &batch.request_ids {
        let (req, _, _) = load(db, ctx, id).await?;
        let row=db.rows("SELECT order_jcs FROM bnk_payment_order_58n WHERE org_id=$1 AND id=$2 AND state='DRAFT'",vec![org.into(),id.as_str().into()]).await?.pop().ok_or_else(inaccessible)?;
        let form = serde_json::from_str(field(&row, "order_jcs")?).map_err(invalid)?;
        let held = preflight(ctx, req.draft(), &form, now)?;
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
                let prior = db.rows("SELECT coalesce(initiator_user_id,actor_id) AS person FROM sys_audit_record WHERE org_id=$1 AND object_id=$2 AND action IN ('payroll.run.calculate','payroll.run.post') AND coalesce(initiator_user_id,actor_id)=$3 LIMIT 1",
                    vec![org.into(), id.as_str().into(),identity(ctx)?.as_str().into()]).await?;
                prior
                    .first()
                    .map(|row| field(row, "person")?.parse().map_err(invalid))
                    .transpose()?
            }
        };
        requests.push((req, held, payroll));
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
    let principal = identity(ctx)?;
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
