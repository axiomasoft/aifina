//! Allocate real signed lots through the settlement writer and consume its sealed legs.
use super::*;
use aifina_ledger::application::settlement_commands::SettlementReceipt;

pub(super) async fn document(
    host: &Host,
    kind: &str,
    number: &str,
    gross: i64,
) -> TestResult<DocumentId> {
    let id = DocumentId::generate();
    let mut tx = begin_write_tx(
        &host.owner,
        &TenantPrologueCtx::from_verified_tenant_ctx(&host.ctx, 1, false)?,
    )
    .await?;
    sqlx::query("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,
        status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id)
        VALUES($1,$2,1,$3,$4,1,$5,'POSTED','RUB',$6,0,'manual','{}',1,'operator',1,$7,$8)")
        .bind(id.as_str()).bind(host.ctx.org_id.as_str()).bind(kind).bind(number).bind(DAY)
        .bind(gross).bind(BUYER_PARTY).bind(BUYER_CONTRACT).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(id)
}

pub(super) fn posting(doc: &DocumentId, minor: i64) -> TestResult<Value> {
    let amount = Money::new(minor, CurrencyCode::RUB)?;
    Ok(
        json!({"documentId":doc,"side":"AR","partyId":BUYER_PARTY,"contractId":BUYER_CONTRACT,
        "economicDate":DAY,"occurredOn":DAY,"functionalCurrency":"RUB",
        "amount":amount,"buBase":amount,"nuBase":amount,"fxSettlementMode":"NONE","rounding":"HALF_UP",
        "directionId":"dir_01J00000000000000000000002","articleId":"art_01J00000000000000000000002"}),
    )
}

pub(super) async fn post(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    body: &Value,
    key: &str,
) -> Result<Option<String>, ProblemDetails> {
    settlement::dispatch(tx.conn(), ctx, "settlement.invoice.post", body, key, now()).await
}

pub(super) async fn clear(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    body: &Value,
    key: &str,
) -> Result<Option<String>, ProblemDetails> {
    ru_vat::command(tx.conn(), ctx, "ru.vat.advance.clear", body, key, now()).await
}

struct Allocation {
    body: Value,
    tranche: Value,
    batches: Vec<aifina_core::PrefixedUlid>,
}

// One shipment. FIFO consumes both April 2 lots and only one minor unit
// of the April 3 lot. Resolve the resulting batch identities by document.
async fn allocate(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    doc: &DocumentId,
) -> TestResult<Allocation> {
    let raw = post(tx, ctx, &posting(doc, 7_320_002)?, "shipment")
        .await?
        .ok_or("no posting")?;
    let receipt: SettlementReceipt = serde_json::from_str(&raw)?;
    assert_eq!(receipt.batch_ids.len(), 3);
    let links: Vec<(String, String, String, String, i64, i64, bool)> = sqlx::query_as(
        "SELECT v.number,v.id,b.id,e.filing_unit_id,l.delta_amount_minor,l.delta_vat_minor,
          b.vat_deduction_entry_id IS NOT NULL
        FROM fin_settlement_leg l JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id
        JOIN fin_entry_seal z ON z.org_id=b.org_id AND z.entry_id=b.clearing_entry_id
        JOIN ru_vat_advance_ledger a ON a.org_id=l.org_id AND a.open_item_id=l.open_item_id
        JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id
        JOIN tax_event e ON e.org_id=v.org_id AND e.id=v.tax_event_id
        WHERE l.leg_role='CREDIT_SETTLEMENT' AND b.batch_kind='CLEARING' ORDER BY v.number")
        .fetch_all(tx.conn()).await?;
    let [tiny, partial, full] = links.as_slice() else {
        return Err("expected three sealed advances".into());
    };
    for (row, want) in [
        (tiny, ("FB-1", -1, 0, false)),
        (partial, ("FB-2", -1, 0, false)),
        (full, ("FB-ORD", -7_320_000, -1_320_000, true)),
    ] {
        assert_eq!((row.0.as_str(), row.4, row.5, row.6), want);
        assert!(receipt.batch_ids.iter().any(|id| id.as_str() == row.2));
    }
    let item = |invoice: &str, batch: &str, vat: &str| {
        json!({"advanceInvoiceId":invoice,
        "clearVat":{"currency":"RUB","minor":vat},"settlementBatchId":batch})
    };
    let body = json!({"filingUnitId":tiny.3,"sourceDocId":doc,"buyerPartyId":BUYER_PARTY,
        "contractId":BUYER_CONTRACT,"shipmentSfNo":"MIXED","salesKvo":"01","advanceDeductionKvo":"22",
        "clearedAdvances":[item(&tiny.1,&tiny.2,"0"),item(&full.1,&full.2,"1320000")]});
    Ok(Allocation {
        body,
        tranche: item(&partial.1, &partial.2, "0"),
        batches: receipt.batch_ids,
    })
}

async fn rejections(host: &Host, doc: &DocumentId) -> TestResult {
    let before = state(host).await?;
    for (case, code, detail) in [
        ("other item", MISMATCH, "expected one scoped source"),
        (
            "tranche",
            MISMATCH,
            "expected original rounded-zero advance",
        ),
        (
            "currency",
            "aifina.tax.currency_mismatch",
            "clearVat currency mismatch",
        ),
        ("empty", "aifina.tax.invalid_input", "clearedAdvances empty"),
    ] {
        let mut tx = write(host, &host.ctx).await?;
        let Allocation {
            mut body, tranche, ..
        } = allocate(&mut tx, &host.ctx, doc).await?;
        let items = &mut body["clearedAdvances"];
        match case {
            "other item" => items[0]["settlementBatchId"] = json!(tranche["settlementBatchId"]),
            "tranche" => items[1] = tranche,
            "currency" => items[1]["clearVat"]["currency"] = json!("USD"),
            _ => *items = json!([]),
        }
        let e = clear(&mut tx, &host.ctx, &body, case)
            .await
            .err()
            .ok_or("invalid allocation accepted")?;
        assert_eq!(
            (e.status, e.code.as_str(), e.detail.as_str()),
            (422, code, detail)
        );
        tx.rollback().await?;
        assert_eq!(state(host).await?, before);
    }
    // Fire only after both books, their settlement claim, and the shipment
    // rate exist. The PURCHASE rate is the final register insert.
    sqlx::raw_sql("CREATE FUNCTION fail_final_rate() RETURNS trigger LANGUAGE plpgsql AS $$
      BEGIN
        IF NEW.book_kind='PURCHASE' AND EXISTS (
          SELECT FROM ru_vat_purchase_book p JOIN ru_vat_advance_clear c ON c.purchase_book_id=p.id
          JOIN fin_settlement_leg l ON l.id=c.id AND l.org_id=c.org_id
          JOIN fin_entry_seal z ON z.entry_id=p.source_entry_id AND z.org_id=p.org_id
          WHERE p.id=NEW.purchase_book_id AND p.deductible_vat_minor=1320000 AND l.delta_vat_minor=-1320000)
          AND EXISTS (SELECT FROM ru_vat_invoice v JOIN ru_vat_sales_book s ON s.vat_invoice_id=v.id
          JOIN ru_vat_book_line_rate r ON r.sales_book_id=s.id JOIN tax_event t ON t.id=v.tax_event_id
          WHERE v.number='MIXED' AND t.event_status='COMMITTED' AND r.base_minor=7320002)
        THEN RAISE EXCEPTION 'final linked purchase rate'; END IF;
        RETURN NEW;
      END $$;
      CREATE TRIGGER fail_final_rate BEFORE INSERT ON ru_vat_book_line_rate
      FOR EACH ROW EXECUTE FUNCTION fail_final_rate()").execute(&host.owner).await?;
    let mut tx = write(host, &host.ctx).await?;
    let allocation = allocate(&mut tx, &host.ctx, doc).await?;
    let e = clear(&mut tx, &host.ctx, &allocation.body, "mixed")
        .await
        .err()
        .ok_or("late abort missed")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (500, "aifina.tax.storage_error")
    );
    assert!(e.detail.contains("final linked purchase rate"), "{e}");
    tx.rollback().await?;
    assert_eq!(state(host).await?, before);
    sqlx::raw_sql(
        "DROP TRIGGER fail_final_rate ON ru_vat_book_line_rate; DROP FUNCTION fail_final_rate()",
    )
    .execute(&host.owner)
    .await?;
    Ok(())
}

async fn check_cleared(host: &Host, result: &Value) -> TestResult {
    assert_eq!(
        result["advanceDeductedVat"],
        json!({"currency":"RUB","minor":"1320000"})
    );
    assert_eq!(
        result["col11aAdvanceSfLine5b"],
        "FB-1 от 2026-04-02; FB-ORD от 2026-04-02"
    );
    let db = FixtureDb::new(&host.owner, &host.ctx);
    db.expect("SELECT concat_ws('/',v.number,i.open_amount_minor,i.open_vat_minor,a.open_vat_minor)
        FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
        JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id ORDER BY 1",
        &["FB-1/0/0/0","FB-2/121/22/22","FB-ORD/0/0/0"]).await?;
    db.expect("SELECT concat_ws('/',v.number,p.kvo_code,p.purchase_gross_minor,p.deductible_vat_minor,
        r.base_minor,r.vat_minor,r.vat_rate_code,p.currency_code,p.col_7a_shipment_sf_ref)
        FROM ru_vat_purchase_book p JOIN ru_vat_advance_clear c ON c.org_id=p.org_id AND c.purchase_book_id=p.id
        JOIN fin_settlement_leg l ON l.org_id=c.org_id AND c.id=l.id AND p.allocation_key=l.id
        JOIN fin_settlement_batch b ON b.org_id=l.org_id AND b.id=l.batch_id AND b.vat_deduction_entry_id=p.source_entry_id
        JOIN ru_vat_advance_ledger a ON a.org_id=l.org_id AND a.open_item_id=l.open_item_id
        JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND p.vat_invoice_id=v.id
        JOIN ru_vat_book_line_rate r ON r.org_id=p.org_id AND r.purchase_book_id=p.id
        JOIN fin_entry_seal z ON z.org_id=p.org_id AND z.entry_id=p.source_entry_id",
        &["FB-ORD/22/7320000/1320000/6000000/1320000/22/122/RUB/MIXED от 2026-04-05"]).await?;
    let (invoice, event, sales, entry, purchase): (String, String, String, String, String) = sqlx::query_as(
        "SELECT v.id,t.id,b.id,b.source_entry_id,p.id FROM ru_vat_invoice v
        JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id
        JOIN ru_vat_sales_book b ON b.org_id=v.org_id AND b.vat_invoice_id=v.id
        JOIN fin_open_item d ON d.org_id=t.org_id AND d.source_document_id=t.source_doc_id
          AND d.source_entry_id=b.source_entry_id AND d.open_amount_minor=0
        JOIN fin_settlement_leg l ON l.org_id=d.org_id AND l.id=v.line_5_payment_docs_jcs::jsonb->0->>'settlementLegId'
        JOIN ru_vat_advance_ledger a ON a.org_id=l.org_id AND a.open_item_id=l.open_item_id
        JOIN ru_vat_invoice x ON x.org_id=a.org_id AND x.id=a.vat_invoice_id AND x.number='FB-1'
        JOIN ru_vat_purchase_book p ON p.org_id=v.org_id
        WHERE v.number='MIXED' AND v.gross_minor=7320002 AND v.vat_minor=0
        AND b.kvo_code='01' AND b.base_0_minor=7320002 AND t.event_status='COMMITTED'
        AND v.line_5_payment_docs_jcs::jsonb->0->>'settlementBatchId'=l.batch_id
        AND v.line_5_payment_docs_jcs::jsonb->0->>'advanceInvoiceId'=x.id
        AND v.line_5_payment_docs_jcs::jsonb->0->'gross'='{\"currency\":\"RUB\",\"minor\":\"1\"}'::jsonb
        AND v.line_5_payment_docs_jcs::jsonb->1->>'number'='FB-ORD'
        AND jsonb_array_length(v.line_5_payment_docs_jcs::jsonb)=2").fetch_one(&host.owner).await?;
    assert_eq!(result["shipmentInvoiceId"], invoice);
    assert_eq!(result["taxEventId"], event);
    assert_eq!(result["salesBookRowId"], sales);
    assert_eq!(result["sourceEntryId"], entry);
    assert_eq!(result["purchaseBookRowIds"], json!([purchase]));
    assert_eq!(result["purchaseBookRowId"], purchase);
    let rows = state(host).await?;
    for (table, n) in [
        ("ru_vat_invoice", 4),
        ("tax_event", 4),
        ("ru_vat_sales_book", 4),
        ("ru_vat_purchase_book", 1),
        ("ru_vat_advance_clear", 1),
        ("ru_vat_book_line_rate", 5),
        ("fin_settlement_batch", 3),
        ("fin_settlement_leg", 6),
    ] {
        assert_eq!(rows[table].len(), n, "{table}");
    }
    Ok(())
}

#[tokio::test]
async fn mixed_shipment_deducts_only_positive_leg_and_unallocates() -> TestResult {
    let (host, digest, _) = registered("advance_clearing").await?;
    let doc = document(&host, "EXEMPT_SALE", "SHIP-MIX", 7_320_002).await?;
    rejections(&host, &doc).await?;
    let mut tx = write(&host, &host.ctx).await?;
    let a = allocate(&mut tx, &host.ctx, &doc).await?;
    let raw = clear(&mut tx, &host.ctx, &a.body, "mixed")
        .await?
        .ok_or("no clear")?;
    tx.commit().await?;
    check_cleared(&host, &serde_json::from_str(&raw)?).await?;
    for batch in &a.batches {
        let undo = json!({"batchId":batch,"occurredOn":DAY,"reason":"cancel allocation"});
        let mut tx = write(&host, &host.ctx).await?;
        let key = format!("undo-{batch}");
        settlement::dispatch(
            tx.conn(),
            &host.ctx,
            "settlement.batch.unallocate",
            &undo,
            &key,
            now(),
        )
        .await?
        .ok_or("no unallocation")?;
        tx.commit().await?;
    }
    let restored = state(&host).await?;
    assert_eq!(restored["ru_vat_purchase_book"].len(), 2);
    assert_eq!(restored["ru_vat_advance_clear"].len(), 1);
    let mut tx = write(&host, &host.ctx).await?;
    let err = settlement::dispatch(
        tx.conn(),
        &host.ctx,
        "settlement.batch.unallocate",
        &json!({"batchId":a.batches[0],"occurredOn":DAY,"reason":"repeat cancellation"}),
        "undo-again",
        now(),
    )
    .await
    .err()
    .ok_or("repeated unallocation accepted")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.ledger.batch_already_unallocated")
    );
    tx.rollback().await?;
    assert_eq!(state(&host).await?, restored);
    verify(&host, &digest).await?;
    let db = FixtureDb::new(&host.owner, &host.ctx);
    db.expect(
        "SELECT count(*)::text FROM fin_settlement_batch b JOIN fin_settlement_batch o
        ON o.org_id=b.org_id AND o.id=b.reversal_of_batch_id
        JOIN fin_journal_entry j ON j.org_id=b.org_id AND j.id=b.clearing_entry_id
        JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
        WHERE j.reversal_of_id=o.clearing_entry_id AND j.is_red_storno
        AND (o.vat_deduction_entry_id IS NULL)=(b.vat_deduction_entry_id IS NULL)",
        &["3"],
    )
    .await?;
    db.expect("SELECT concat_ws('/',p.purchase_gross_minor,p.deductible_vat_minor,r.base_minor,r.vat_minor)
        FROM ru_vat_purchase_book p JOIN ru_vat_purchase_book o ON o.org_id=p.org_id AND o.id=p.corrects_row_id
        JOIN ru_vat_book_line_rate r ON r.org_id=p.org_id AND r.purchase_book_id=p.id
        JOIN fin_journal_entry j ON j.org_id=p.org_id AND j.id=p.source_entry_id AND j.reversal_of_id=o.source_entry_id
        JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
        WHERE j.is_red_storno AND p.vat_invoice_id=o.vat_invoice_id",
        &["-7320000/-1320000/-6000000/-1320000"]).await?;
    db.expect(
        "SELECT open_amount_minor::text FROM fin_open_item WHERE item_kind='AR_INVOICE'",
        &["7320002"],
    )
    .await?;
    Ok(())
}
