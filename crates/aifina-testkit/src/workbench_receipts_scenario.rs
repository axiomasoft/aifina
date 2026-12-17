//! Shared workbench inputs and independent persisted outcomes for both command hosts.
use crate::{
    document_scenario::Call,
    primary_posting_scenario::{
        DOC, Host, Reply, Res, draft,
        evidence::{GRAPH, ORIGINAL},
        stock,
    },
};
use aifina_core::{CommandReceiptId, OrgId, jcs_sha256_hex};
use serde_json::{Value, json};

/// Page used by the chief workbench.
pub const DRAFTS: &str = "docs.workbench.drafts";
/// Original edited line.
pub const LINE: &str = "lin_00000000000000000000000002";
/// Expected editable problem path.
pub const POINTER: &str = "/resources/lin_00000000000000000000000002";
/// Exact stale or inaccessible draft diagnostic.
pub const CONFLICT: &str = "aifina.ledger.draft_revision_conflict";
/// Owner-scoped audit projection, stable across randomized command and journal identities.
const OUTCOME: &str = "SELECT d.id||'|'||d.status||'|'||d.draft_revision||'|'||d.total_minor||'|'||d.total_tax_minor||'|'||d.currency||'|'||m.qty_micro||'|'||m.amount_minor||'|'||m.currency||'|'||m.warehouse_id||'|'||m.item_variant_id FROM doc_header d JOIN accum_generic_movement m ON m.org_id=d.org_id AND m.recorder_doc_id=d.id WHERE d.org_id=$1 ORDER BY 1";
const EXPECT: &[&str] = &[
    "doc_00000000000000000000000001|POSTED|1|14884|2684|RUB|2000000|12200|RUB|whs_00000000000000000000000007|sku_00000000000000000000000008",
];
const JOURNAL: &str = "SELECT e.document_id||'|'||l.book_code||'|'||l.side||'|'||l.account_version_id||'|'||l.amount_minor||'|'||l.currency FROM fin_journal_entry e JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id WHERE e.org_id=$1 ORDER BY 1";
const ENTRIES: &[&str] = &[
    "doc_00000000000000000000000001|MGMT|credit|acv_01J00000000000000000000062|17|RUB",
    "doc_00000000000000000000000001|MGMT|debit|acv_01J00000000000000000000051|17|RUB",
    "doc_00000000000000000000000001|RSBU|credit|acv_01J00000000000000000000062|17|RUB",
    "doc_00000000000000000000000001|RSBU|debit|acv_01J00000000000000000000051|17|RUB",
];

/// Capture a real OCR coordinate and a visible invoice number with the primary graph.
pub fn create() -> Res<Call> {
    let mut c = draft()?;
    c.body["renderData"]["ocr_bbox_json"] =
        json!([{"field":"doc_number","label":"Number","bounds":[10,20,90,35]}]);
    Ok(c)
}
/// Read a real draft page and edit its selected dimension.
pub fn edited(page: &Value, org: &OrgId) -> Res<Value> {
    let items = page["items"].as_array().ok_or("missing page")?;
    assert_eq!(items.len(), 1);
    let mut d = items[0].to_owned();
    assert_eq!(d["id"], DOC);
    assert_eq!(d["orgId"], org.as_str());
    assert_eq!(d["number"], "412");
    assert_eq!(d["date"], "2026-04-15");
    assert_eq!(d["revision"], 1);
    assert_eq!(d["ocrBoxes"][0]["bounds"], json!([10, 20, 90, 35]));
    assert_eq!(
        d["lines"],
        json!([{"id":LINE,"amount":{"minor":"14884","currency":"RUB"}}])
    );
    assert_eq!(d["resources"], json!({}));
    let cmd = CommandReceiptId::parse(d["cmdId"].as_str().ok_or("command ID")?)?;
    assert_eq!(d["idempotencyKey"], format!("post-{cmd}"));
    d["resources"] = stock()?.body["resources"].take();
    d["resources"][LINE]["scopeKind"] = json!("CASH_DESK_50");
    Ok(d)
}
/// Verify field recovery and return corrected values for a new attempt.
pub fn correct(mut d: Value, previous: &str) -> Res<Value> {
    assert_ne!(d["idempotencyKey"], previous);
    assert_eq!(d["resources"][LINE]["scopeKind"], "CASH_DESK_50");
    assert_eq!(
        d["resources"][LINE]["warehouseId"],
        "whs_00000000000000000000000007"
    );
    assert_eq!(d["ocrBoxes"][0]["field"], "doc_number");
    assert_eq!(d["number"], "412");
    d["resources"][LINE]["scopeKind"] = json!("STOCK_SKU");
    Ok(d)
}

fn committed(reply: Reply, replay: bool) -> Res<String> {
    let (receipt, flag, doc) = reply.map_err(|p| format!("{p:?}"))?;
    CommandReceiptId::parse(&receipt)?;
    assert_eq!((flag, doc.as_str()), (replay, DOC));
    Ok(receipt)
}

/// Validate absence of partial postings when a transport is cut or an edit is rejected.
pub async fn unchanged<H: Host>(h: &H) -> Res {
    assert_eq!(h.rows(GRAPH).await?, ORIGINAL);
    assert_eq!(h.rows("SELECT status||'|'||draft_revision||'|'||total_minor FROM doc_header WHERE org_id=$1 AND id='doc_00000000000000000000000001'").await?,["DRAFT|1|14884"]);
    assert!(h.rows(OUTCOME).await?.is_empty());
    assert!(h.rows(JOURNAL).await?.is_empty());
    assert_eq!(h.rows(H::POST_EFFECTS).await?, ["0"]);
    Ok(())
}

/// Exact accepted effects, including one receipt for this post and a single ledger entry.
pub async fn outcome<H: Host>(h: &H, receipt: &str, key: &str) -> Res<String> {
    let moves = h.rows(OUTCOME).await?;
    assert_eq!(moves, EXPECT);
    let entries = h.rows(JOURNAL).await?;
    assert_eq!(entries, ENTRIES);
    assert_eq!(h.rows(H::POST_EFFECTS).await?, ["1"]);
    let rows = h.rows(H::RECEIPTS).await?;
    let actual: Vec<_> = rows
        .iter()
        .filter(|row| !row.starts_with("effect|"))
        .collect();
    assert_eq!(actual.len(), 2, "one create and one post");
    assert_eq!(
        actual
            .iter()
            .filter(|r| r.split('|').take(2).eq([receipt, key]))
            .count(),
        1
    );
    assert_eq!(h.rows(GRAPH).await?, ORIGINAL);
    Ok(jcs_sha256_hex(&(moves, entries))?)
}

/// Compare clean serial delivery with pre-dispatch loss, staged rollback, concurrent duplicate
/// delivery and a lost committed response. Generated identities are checked inside each run.
pub async fn exercise<H: Host>(h: &mut H, disrupt: bool) -> Res<String> {
    let created = committed(h.send(create()?).await, false)?;
    h.install().await?;
    let post = stock()?;
    if disrupt {
        h.reopen().await?;
        unchanged(h).await?;
        h.interrupt(stock()?).await?;
        h.reopen().await?;
        unchanged(h).await?;
    }
    let id = if disrupt {
        let (a, b) = h.race(stock()?, stock()?).await?;
        let (winner, duplicate) = if matches!(a, Ok((_, false, _))) {
            (a, b)
        } else {
            (b, a)
        };
        let id = committed(winner, false)?;
        assert_eq!(committed(duplicate, true)?, id);
        id
    } else {
        committed(h.send(stock()?).await, false)?
    };
    assert_ne!(id, created);
    let result = outcome(h, &id, &post.idempotency).await?;
    let before = h.rows(H::RECEIPTS).await?;
    h.reopen().await?;
    assert_eq!(committed(h.send(stock()?).await, true)?, id);
    let mut changed = stock()?;
    changed.body["expectedDraftRevision"] = json!(2);
    let (status, code, _) = h
        .send(changed)
        .await
        .err()
        .ok_or("changed body must conflict")?;
    assert_eq!(
        (status, code.as_str()),
        (
            crate::document_scenario::idempotency_mismatch_status(H::MISMATCH),
            H::MISMATCH
        )
    );
    assert_eq!(h.rows(H::RECEIPTS).await?, before);
    assert_eq!(outcome(h, &id, &post.idempotency).await?, result);
    Ok(result)
}
