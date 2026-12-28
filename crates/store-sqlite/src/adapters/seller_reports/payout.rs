use super::*;
use crate::engines::bank::statement::statement_row;
use aifina_config_marketplaces::reconciliation::{BankDecision, reconcile_bank};
use aifina_treasury::forecast::query::WorkCalendar;

pub(super) async fn link(
    db: &mut impl StatementStore,
    ctx: &TenantCtx,
    sel: &Selection,
    h: &Row,
    payload: &Value,
) -> Result<()> {
    require(
        h["posting_status"] == "POSTED",
        "payout requires a posted report",
    )?;
    // A scheduled reconciliation can age an existing shortfall without a new credit.
    if payload["checkOnly"] == true && payload.get("bankStatementRowId").is_none() {
        return Ok(());
    }
    let id: PrefixedUlid =
        serde_json::from_value(payload["bankStatementRowId"].clone()).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    db.lock(org, id.as_str()).await?;
    let row = statement_row(db, ctx, &id)
        .await?
        .ok_or_else(|| invalid("unknown statement row"))?;
    let entry = row
        .journal_entry_id
        .ok_or_else(|| invalid("statement has no posted journal"))?;
    let bank = row.entry;
    require(
        bank.status == aifina_ports::BankStatementEntryStatus::PostedSettled
            && !row.expired
            && bank.is_credit
            && bank.amount.minor > 0
            && bank.amount.currency.as_str() == h["currency"]
            && bank.counterparty_inn == h["payer_identifier"],
        "statement direction, payer, status or currency differs",
    )?;
    // The pair is the correspondence. Two unrelated legs in the same journal are insufficient.
    // A bank document can carry the report analytic through the credit leg's open item.
    one(db,"SELECT j.id FROM fin_journal_entry j JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
        JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
        JOIN fin_journal_line d ON d.org_id=j.org_id AND d.entry_id=j.id AND d.line_no=p.debit_line_no
        JOIN fin_journal_line c ON c.org_id=j.org_id AND c.entry_id=j.id AND c.line_no=p.credit_line_no
        JOIN fin_account_version dv ON dv.org_id=d.org_id AND dv.id=d.account_version_id
        JOIN fin_account_version cv ON cv.org_id=c.org_id AND cv.id=c.account_version_id
        LEFT JOIN fin_open_item i ON i.org_id=c.org_id AND i.book_code=c.book_code AND i.id=c.open_item_id
        WHERE j.org_id=$1 AND j.id=$2 AND j.book_code='RSBU' AND NOT j.is_red_storno
        AND j.id<>$8 AND (j.document_id=$3 OR (i.source_document_id=$3 AND i.source_entry_id=$8))
        AND c.contract_id=$4 AND d.side='debit' AND c.side='credit' AND dv.code='51' AND cv.code='76.09'
        AND d.currency=$5 AND c.currency=$5 AND d.amount_minor=$6 AND c.amount_minor=$6
        AND p.base_amount_minor=d.base_amount_minor AND p.base_amount_minor=c.base_amount_minor
        AND j.occurred_on=$7",
        vec![org.into(),entry.as_str().into(),h["document_id"].as_str().into(),h["contract_id"].as_str().into(),h["currency"].as_str().into(),
        bank.amount.minor.into(),bank.booking_date.to_string().into(),h["journal_entry_id"].as_str().into()]).await?;
    db.execute("INSERT INTO mkt_payout_reconciliation(org_id,id,seller_cabinet_id,report_id,bank_statement_row_id,journal_entry_id,amount_minor)
        VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
        vec![org.into(),PrefixedUlid::generate("pay").map_err(invalid)?.to_string().into(),sel.cabinet_id.as_str().into(),h["id"].as_str().into(),
        id.as_str().into(),entry.as_str().into(),bank.amount.minor.into()]).await?;
    // Either unique key can collide. Only the exact original evidence is a replay.
    let saved = db.rows("SELECT id FROM mkt_payout_reconciliation WHERE org_id=$1 AND report_id=$2
        AND bank_statement_row_id=$3 AND journal_entry_id=$4 AND amount_minor=$5 AND seller_cabinet_id=$6",
        bind![org, h["id"].as_str(), id.as_str(), entry.as_str(), bank.amount.minor, sel.cabinet_id.as_str()]).await?;
    if saved.is_empty() {
        return Err(
            invalid("statement or journal already linked to another payout").with_status(409),
        );
    }
    Ok(())
}

pub(super) fn classify(
    expected: WireMoney,
    settled_minor: i64,
    link_count: i64,
    calendar_jcs: &str,
    payout_due_on: BusinessDate,
    now: i64,
) -> Result<(&'static str, WireMoney)> {
    let calendar = WorkCalendar {
        overrides: serde_json::from_str(calendar_jcs).map_err(invalid)?,
    };
    let as_of = BusinessDate::from_utc_ms(now).map_err(invalid)?;
    let mut day = payout_due_on;
    let mut days = 0;
    while day < as_of && days <= 5 {
        day = calendar.next_settlement_day(day)?;
        if day <= as_of {
            days += 1;
        }
    }
    let settled = WireMoney::new(settled_minor, expected.currency);
    let (status, residual) = match reconcile_bank(expected, settled, days)? {
        BankDecision::Matched if link_count == 0 => ("AWAITING_RECEIPT", expected),
        BankDecision::Matched => ("MATCHED_ZERO_DELTA", WireMoney::new(0, expected.currency)),
        BankDecision::InTransit(residual) => ("PARTIAL_PAYOUT_IN_TRANSIT", residual),
        BankDecision::Alert(residual) => ("DISCREPANCY_ALERT", residual),
    };
    Ok((status, residual))
}

pub(super) async fn balance(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    h: &Row,
    now: i64,
) -> Result<Value> {
    let expected = amount(h, "expected")?;
    let due_on: BusinessDate = field(h, "payout_due_on")?;
    let evidence=db.rows("SELECT bank_statement_row_id,journal_entry_id,CAST(amount_minor AS TEXT) AS minor
        FROM mkt_payout_reconciliation WHERE org_id=$1 AND report_id=$2 ORDER BY bank_statement_row_id",
        vec![ctx.org_id.as_str().into(),h["id"].as_str().into()]).await?;
    let mut total = 0i64;
    let mut links = Vec::with_capacity(evidence.len());
    for r in evidence {
        total = total
            .checked_add(field(&r, "minor")?)
            .ok_or_else(|| invalid("payout total overflow"))?;
        links.push(json!({"bankStatementRowId":r["bank_statement_row_id"],"journalEntryId":r["journal_entry_id"]}));
    }
    let settled = WireMoney::new(total, expected.currency);
    let (status, residual) = classify(
        expected,
        total,
        i64::try_from(links.len()).map_err(invalid)?,
        &h["calendar_jcs"],
        due_on,
        now,
    )?;
    Ok(
        json!({"expected":expected,"settled":settled,"residual":residual,"status":status,"evidence":links}),
    )
}

// Deliver to the organization's persistent inbox under the report writer lock.
// Reconciliation commands may repeat with different transport receipt keys.
pub(super) async fn notify(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sel: &Selection,
    h: &Row,
    balance: &Value,
    now: i64,
) -> Result<()> {
    if balance["status"] != "DISCREPANCY_ALERT" {
        return Ok(());
    }
    let residual: WireMoney =
        serde_json::from_value(balance["residual"].clone()).map_err(invalid)?;
    let reason = if residual.minor < 0 {
        "OVERPAYMENT"
    } else {
        "OVERDUE"
    };
    let org = ctx.org_id.as_str();
    let key = jcs_sha256_hex(&(org, &sel.cabinet_id, &h["id"], reason)).map_err(invalid)?;
    let payload=canonicalize_jcs_string(&json!({"cabinetId":sel.cabinet_id,"reportId":h["id"],"externalReportId":sel.external_report_id,"reason":reason,"residual":residual})).map_err(invalid)?;
    db.execute("INSERT INTO sync_inbox(org_id,id,created_at,idempotency_key,item_type,payload,received_at,status,reason)
      SELECT $1,$2,$3,$4,'DISCREPANCY_ALERT',$5,$3,'UNREAD',$6
      WHERE NOT EXISTS (SELECT 1 FROM sync_inbox WHERE org_id=$1 AND item_type='DISCREPANCY_ALERT' AND idempotency_key=$4)",
      bind![org,PrefixedUlid::generate("msg").map_err(invalid)?.to_string(),now,key,payload,reason]).await?;
    Ok(())
}
