//! One foreign-key-complete purchase observed before failure, after retry and after replay.

use super::books::claim_new;
use crate::document_scenario::Call;
use serde_json::json;
use std::{collections::BTreeMap, fmt::Debug};

/// Isolated purchase document used only by the rollback scenario.
pub const DOCUMENT: &str = "doc_01J0000000000000000000042R";

/// Exactly the same request is sent on the failed attempt, retry and replay.
pub fn purchase(filing_unit: &str) -> Call {
    claim_new(
        "ru-vat-rollback",
        filing_unit,
        DOCUMENT,
        "П-RETRY",
        1_000_000,
        json!({"titleTransferDate":"2026-04-15","physicalReceiptDate":"2026-04-15",
            "targetVatPeriod":"2026-Q2","claimDate":"2026-04-15","allocationKey":"__INJECT_ROLLBACK__"}),
    )
}

/// All columns, in primary-key order. Bind organization, document, key and filing unit.
pub fn evidence_queries(pg: bool) -> Vec<(&'static str, String)> {
    let scope = "WITH request(org,doc,idem,unit) AS (VALUES(CAST($1 AS TEXT),CAST($2 AS TEXT),CAST($3 AS TEXT),CAST($4 AS TEXT))),
        events AS (SELECT id FROM tax_event, request WHERE org_id=org AND (source_doc_id=doc OR idempotency_key=idem||':tax')),
        ledger AS (SELECT id FROM tax_ledger_entry, request WHERE org_id=org AND event_id IN (SELECT id FROM events)),
        invoices AS (SELECT id FROM ru_vat_invoice, request WHERE org_id=org AND tax_event_id IN (SELECT id FROM events)),
        books AS (SELECT id FROM ru_vat_purchase_book, request WHERE org_id=org AND vat_invoice_id IN (SELECT id FROM invoices)),
        entries AS (SELECT id FROM fin_journal_entry, request WHERE org_id=org AND (document_id=doc OR idempotency_key=idem||':gl'))";
    let (outbox, outbox_filter, outbox_key, receipt, receipt_filter) = if pg {
        (
            "sys_outbox",
            "topic='ru.vat.purchase_book.claim' AND payload_jcs::jsonb #>> '{newInvoice,sourceDocId}'=doc",
            "event_id",
            "cmd_receipt",
            "idempotency_key=idem AND (status<>'IN_PROGRESS' OR lease_until_epoch_secs IS DISTINCT FROM 0 OR result_json IS NOT NULL)",
        )
    } else {
        (
            "sync_outbox",
            "idempotency_key=idem",
            "id",
            "local_cmd_receipt",
            "idempotency_key=idem",
        )
    };
    [
        ("tax_event", "id IN (SELECT id FROM events)", "id"),
        ("tax_ledger_entry", "id IN (SELECT id FROM ledger)", "id"),
        ("tax_entry_tag", "ledger_entry_id IN (SELECT id FROM ledger)", "ledger_entry_id,tag_code"),
        ("tax_threshold_state", "filing_unit_id=unit", "id"),
        ("ru_vat_invoice", "id IN (SELECT id FROM invoices)", "id"),
        ("ru_vat_deduction_cap", "vat_invoice_id IN (SELECT id FROM invoices)", "id"),
        ("ru_vat_purchase_book", "id IN (SELECT id FROM books)", "id"),
        ("ru_vat_book_line_rate", "purchase_book_id IN (SELECT id FROM books)", "id"),
        ("fin_journal_entry", "id IN (SELECT id FROM entries)", "id"),
        ("fin_journal_line", "entry_id IN (SELECT id FROM entries)", "entry_id,line_no"),
        ("fin_journal_corr_pair", "entry_id IN (SELECT id FROM entries)", "id"),
        ("fin_entry_seal", "entry_id IN (SELECT id FROM entries)", "entry_id"),
        (outbox, outbox_filter, outbox_key),
        (receipt, receipt_filter, "idempotency_key"),
    ].into_iter().map(|(table, filter, key)| {
        let columns = if pg { "row_to_json(t)::text" } else { "t.*" };
        let sql = format!("{scope} SELECT {columns} FROM {table} t, request WHERE org_id=org AND {filter} ORDER BY {key}");
        (table, if pg { sql } else { sql.replace('$', "?") })
    }).collect()
}

/// Checks absence of partial effects, one complete posting on retry, and byte-stable rows on replay.
///
/// `injected` is how the armed trigger's failure reaches the caller: SQLite surfaces the RAISE
/// text, while erp-sdk v2 sanitizes PostgreSQL errors to a 500 storage problem. The disarmed
/// retry below then proves the trigger, not something else, caused that failure.
pub async fn verify<Row: Debug + PartialEq>(
    write: impl AsyncFn() -> Result<(String, bool), String>,
    capture: impl AsyncFn() -> Result<BTreeMap<&'static str, Vec<Row>>, String>,
    disarm: impl AsyncFnOnce() -> Result<(), String>,
    injected: &str,
) -> Result<(), String> {
    let before = capture().await?;
    for (table, rows) in &before {
        if *table != "tax_threshold_state" {
            assert!(rows.is_empty(), "unexpected starting rows in {table}");
        }
    }
    let failed = write().await;
    assert!(
        matches!(failed, Err(ref e) if e.contains(injected)),
        "{failed:?}"
    );
    assert_eq!(capture().await?, before);
    disarm().await?;
    let (id, replayed) = write().await?;
    assert!(!replayed);
    let committed = capture().await?;
    for (table, rows) in &committed {
        match *table {
            "tax_threshold_state" => continue,
            "tax_entry_tag" => assert!(!rows.is_empty()),
            "fin_journal_entry" | "fin_entry_seal" | "fin_journal_corr_pair" => {
                assert_eq!(rows.len(), 2, "{table}")
            }
            "fin_journal_line" => assert_eq!(rows.len(), 4),
            _ => assert_eq!(rows.len(), 1, "{table}"),
        }
    }
    assert_eq!(write().await?, (id, true));
    assert_eq!(capture().await?, committed);
    Ok(())
}
