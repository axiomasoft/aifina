//! Keyset page of visible primary drafts from the same tenant snapshot as the line details.
use crate::invalid;
use aifina_core::{CommandReceiptId, DocumentId, ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde_json::{Value, json};

pub(crate) const DRAFTS: &str = "docs.workbench.drafts";
pub(crate) const SEARCH: &str = "docs.workbench.search";

pub(crate) async fn page(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    term: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    if term.len() > 160 {
        return Err(invalid("workbench filter too long"));
    }
    let search = key == SEARCH;
    let predicate = if search {
        "(d.id LIKE $3 OR jsonb(d.ext) -> 'sellerTitle' ->> 'number' LIKE $3)"
    } else if term.starts_with('=') {
        "d.id >= $3"
    } else {
        "d.id > $3"
    };
    let filter = if search {
        format!("%{term}%")
    } else {
        term.trim_start_matches('=').to_owned()
    };
    let sql=format!("SELECT d.id,d.economic_date,CAST(d.draft_revision AS TEXT) AS revision,CAST(d.ext AS TEXT) AS ext
      FROM doc_header d JOIN doc_primary_header h ON h.org_id=d.org_id AND h.id=d.id
      WHERE d.org_id=$1 AND d.status='DRAFT' AND ($2='*' OR replace(',' || $2 || ',', ',' || d.direction_id || ',', '') <> ',' || $2 || ',')
        AND {predicate} ORDER BY d.id LIMIT 3");
    let rows = db
        .rows(
            &sql,
            vec![
                ctx.org_id.as_str().into(),
                ctx.visible_direction_ids.clone().into(),
                filter.into(),
            ],
        )
        .await?;
    let mut items = Vec::new();
    for row in rows {
        let get = |key: &str| row.get(key).ok_or_else(|| invalid(key));
        let id = DocumentId::parse(get("id")?).map_err(invalid)?;
        let ext: Value = serde_json::from_str(get("ext")?).map_err(invalid)?;
        let number = ext
            .pointer("/sellerTitle/number")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if search {
            items.push(json!({"id":id,"label":if number.is_empty(){id.as_str()}else{number}}));
            continue;
        }
        let revision: i64 = get("revision")?.parse().map_err(invalid)?;

        let doc = crate::storage::load(db, ctx, &id).await?;
        let lines: Vec<_> = doc
            .lines
            .iter()
            .map(|l| json!({"id":l.id,"amount":l.totals.gross}))
            .collect();
        items.push(json!({"id":id,"orgId":ctx.org_id,"date":get("economic_date")?,
          "number":number,
          "ocrBoxes":ext["ocr_bbox_json"].as_array().cloned().unwrap_or_default(),
          "lines":lines,"resources":ext["resources"].as_object().cloned().unwrap_or_default(),
          "revision":revision,"cmdId":CommandReceiptId::generate(),"idempotencyKey":format!("post-{id}-{revision}")}));
    }
    Ok(QueryPage {
        data: json!({"items":items}),
        next_cursor: None,
    })
}

/// Look up a committed ledger reference for the visible, posted aggregate.
pub(crate) async fn journal(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let rows=db.rows("SELECT e.id FROM doc_header d JOIN fin_journal_entry e ON e.org_id=d.org_id AND e.document_id=d.id
      JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
      WHERE d.org_id=$1 AND d.id=$2 AND d.status='POSTED' AND $3='*' AND (NOT e.is_sensitive_entry OR $4=1)
      ORDER BY e.id LIMIT 1",vec![ctx.org_id.as_str().into(),id.as_str().into(),ctx.visible_direction_ids.clone().into(),i64::from(ctx.read_sensitive).into()]).await?;
    Ok(QueryPage {
        data: json!({"journalEntryId":rows.first().and_then(|r|r.get("id"))}),
        next_cursor: None,
    })
}

/// Page the stock dimensions that can be assigned to primary lines.
pub(crate) async fn dimensions(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let items = db.rows("SELECT DISTINCT warehouse_id AS warehouse,item_variant_id AS variant FROM inv_availability_slot
        WHERE org_id=$1 AND scope_kind='STOCK_SKU' AND $2='*' ORDER BY warehouse_id,item_variant_id LIMIT 50",
        vec![ctx.org_id.as_str().into(),ctx.visible_direction_ids.clone().into()]).await?;
    Ok(QueryPage {
        data: json!({"items":items}),
        next_cursor: None,
    })
}

pub(crate) async fn preview(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
    book: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let rows=db.rows("SELECT d.code AS debit,c.code AS credit,CAST(p.base_amount_minor AS TEXT) AS amount,e.functional_currency AS currency
      FROM fin_journal_corr_pair p JOIN fin_journal_entry e ON e.org_id=p.org_id AND e.id=p.entry_id
      JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
      JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
      WHERE e.org_id=$1 AND e.document_id=$2 AND p.book_code=$3 AND $4='*' AND $5=1
      ORDER BY e.id,p.debit_line_no,p.credit_line_no,p.id LIMIT 80",vec![ctx.org_id.as_str().into(),
        id.as_str().into(),book.into(),ctx.visible_direction_ids.clone().into(),i64::from(ctx.read_sensitive).into()]).await?;
    let mut items = Vec::new();
    for row in rows {
        let field = |k: &str| row.get(k).ok_or_else(|| invalid(k));
        let amount = aifina_core::WireMoney::new(
            field("amount")?.parse().map_err(invalid)?,
            field("currency")?.parse().map_err(invalid)?,
        );
        items.push(json!({"debit_account":field("debit")?,"credit_account":field("credit")?,"amount":amount}));
    }
    Ok(QueryPage {
        data: json!({"items":items}),
        next_cursor: None,
    })
}
