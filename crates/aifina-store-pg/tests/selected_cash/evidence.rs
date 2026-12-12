use super::*;
use aifina_ports::{QueryRequest, SemanticQuery};
use aifina_store_sqlite::adapters::finbridge::fixtures::Database;

use std::collections::BTreeMap;

pub(super) async fn state(host: &Host) -> TestResult<BTreeMap<&'static str, Vec<String>>> {
    let db = FixtureDb::new(&host.owner, &host.ctx);
    let mut result = BTreeMap::new();
    for name in [
        "fin_journal_sequence",
        "fin_posting_group",
        "fin_journal_entry",
        "fin_entry_seal",
        "fin_journal_line",
        "fin_journal_corr_pair",
        "fin_open_item",
        "finbridge_inbox_fact",
        "finbridge_fact_posting_group",
        "finbridge_posting_provenance",
        "finbridge_balance",
        "finbridge_economic_identity",
        "fin_period_lock",
        "tax_period_lock",
        "finbridge_delivery",
        "finbridge_stream",
        "tax_event",
        "tax_ledger_entry",
        "tax_entry_tag",
        "tax_threshold_state",
        "ru_usn_kudir_entry",
        "ru_vat_invoice",
        "ru_vat_sales_book",
        "ru_vat_book_line_rate",
        "ru_vat_advance_ledger",
        "cmd_receipt",
        "sys_outbox",
        "sys_tenant_sync_seq",
        "sync_entity_changelog",
    ] {
        result.insert(name, db.snapshot(name).await?);
    }
    Ok(result)
}

async fn view(host: &Host, key: &str, filters: Value) -> TestResult<Value> {
    Ok(host
        .query
        .execute(
            &host.ctx,
            QueryRequest {
                view_key: key.into(),
                filters,
                cursor: None,
                limit: 10,
            },
        )
        .await?
        .data)
}

pub(super) async fn verify(
    host: &Host,
    cash: &SelectedCash,
    expected: &Expected,
    reference: &str,
) -> TestResult<String> {
    let db = FixtureDb::new(&host.owner, &host.ctx);
    let org = host.ctx.org_id.as_str();
    let pairs: Vec<(String, String, i64)> = sqlx::query_as(
        "SELECT dr.code,cr.code,p.base_amount_minor FROM fin_journal_entry j
         JOIN fin_entry_seal s ON s.org_id=j.org_id AND s.entry_id=j.id
         JOIN fin_journal_corr_pair p ON p.org_id=j.org_id AND p.entry_id=j.id
         JOIN fin_account_version dr ON dr.org_id=p.org_id AND dr.id=p.debit_account_ver_id
         JOIN fin_account_version cr ON cr.org_id=p.org_id AND cr.id=p.credit_account_ver_id
         WHERE j.org_id=$1 AND j.document_id=$2 AND j.book_code='RSBU' ORDER BY dr.code",
    )
    .bind(org)
    .bind(cash.document.as_str())
    .fetch_all(&host.owner)
    .await?;
    assert_eq!(
        pairs,
        [
            ("51".into(), "62.02".into(), expected.gross),
            ("76.АВ".into(), "68.02".into(), expected.vat)
        ]
    );
    db.expect("SELECT (SELECT count(*) FROM tax_event)||'/'||(SELECT count(*) FROM tax_ledger_entry)
           ||'/'||(SELECT count(*) FROM ru_usn_kudir_entry)||'/'||(SELECT count(*) FROM tax_threshold_state)",&["1/1/1/1"]).await?;
    let (event,net,ytd,base,vat,status,breach):(String,i64,i64,i64,i64,String,bool)=sqlx::query_as(
        "SELECT e.id,k.income_gr4_minor,k.ytd_income_minor,l.base_amount_minor,l.tax_amount_minor,t.status,
         t.breached_at_ms IS NOT NULL
         FROM tax_event e JOIN tax_ledger_entry l ON l.org_id=e.org_id AND l.event_id=e.id AND l.filing_unit_id=e.filing_unit_id
         JOIN ru_usn_kudir_entry k ON k.org_id=e.org_id AND k.tax_event_id=e.id AND k.filing_unit_id=e.filing_unit_id
         JOIN tax_threshold_state t ON t.org_id=k.org_id AND t.filing_unit_id=k.filing_unit_id AND t.window_key=e.reporting_period
         JOIN fin_entry_seal s ON s.org_id=k.org_id AND s.entry_id=k.source_entry_id AND s.sealed_at<=e.recorded_at_ms
         WHERE e.org_id=$1 AND e.tenant_id=$2 AND e.source_doc_id=$3 AND k.source_entry_id=$4 AND l.rule_id=$5
         AND e.idempotency_key=$6 AND e.event_status='COMMITTED' AND e.reporting_period='2026-Q2'
         AND e.economic_date=k.operation_date AND l.sign=1 AND l.reporting_currency='RUB' AND l.currency_code='RUB'
         AND l.reporting_base_minor=l.base_amount_minor AND l.reporting_tax_minor=l.tax_amount_minor
         AND t.tx_count=1 AND t.gross_amount_minor=k.ytd_income_minor
         AND (t.breached_at_ms IS NULL OR t.breached_at_ms=e.recorded_at_ms)")
        .bind(org).bind(host.ctx.tenant_id.as_str()).bind(cash.document.as_str()).bind(cash.entry.as_str())
        .bind(cash.policy.rule_version_id.as_str()).bind(format!("{reference}:tax")).fetch_one(&host.owner).await?;
    assert_eq!(
        (net, ytd, base, vat),
        (expected.net, expected.ytd, expected.gross, expected.vat)
    );
    assert_eq!(
        (status.as_str(), breach),
        (expected.status, expected.status == "BREACHED")
    );
    let rows = view(
        host,
        "tax.usn.kudir",
        json!({"filingUnitId":cash.filing_unit,"period":"2026-Q2"}),
    )
    .await?;
    let [row] = rows.as_array().ok_or("book rows")?.as_slice() else {
        return Err("expected one cash income".into());
    };
    assert_eq!(row["primaryDocRef"], expected.number);
    assert_eq!(row["sourceEntryId"], cash.entry.as_str());
    assert_eq!(row["operationDate"], "2026-04-02");
    assert_eq!(row["category"], "CASH_INCOME");
    assert_eq!(row["taxEventId"], event);
    assert_eq!(
        row["incomeGr4"],
        json!({"minor":expected.net.to_string(),"currency":"RUB"})
    );
    assert_eq!(row["expenseGr5"], json!({"minor":"0","currency":"RUB"}));
    assert_eq!(row["packSha256"], cash.policy.pack_sha256);
    assert_eq!(row["ruleSnapshotHash"], cash.policy.rule_snapshot_hash);
    for (date, count, amount, expected_status) in [
        ("2026-04-01", 0, 28_400_020_000, "BELOW"),
        ("2026-04-02", 1, expected.ytd, expected.status),
    ] {
        let history = view(host, "tax.evaluate_thresholds", json!({"asOfDate":date})).await?;
        let [item] = history.as_array().ok_or("history")?.as_slice() else {
            return Err("expected one threshold".into());
        };
        assert_eq!(item["filingUnitId"], cash.filing_unit.as_str());
        assert_eq!(item["windowKey"], "2026-Q2");
        assert_eq!(item["txCount"], count);
        assert_eq!(
            item["gross"],
            json!({"minor":amount.to_string(),"currency":"RUB"})
        );
        assert_eq!(item["status"], expected_status);
    }
    Ok(event)
}
