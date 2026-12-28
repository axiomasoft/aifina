use super::*;
use aifina_bridges::finbridge::fixtures::owner;
use clearing::{clear, document, post, posting};
use tokio::{
    sync::Barrier,
    time::{Duration, timeout},
};

#[tokio::test]
async fn exempt_payment_has_no_taxable_advance_or_deduction() -> TestResult {
    let (host, digest, _) = seed("advance_exempt", Case::Osno).await?;
    let doc = document(&host, "EXEMPT_CAPTURE", "EXEMPT-1", 1).await?;
    let mut body = posting(&doc, 1)?;
    body["advanceVatBasis"] = json!({"rate":{"num":0,"den":1},"rounding":"HALF_UP",
        "rateCode":"EXEMPT","taxExempt":true});
    let receipt = owner(&host.bus, &host.ctx, "settlement.payment.post", body).await?;
    let unit: String = sqlx::query_scalar(
        "SELECT filing_unit_id FROM tax_period_lock WHERE reporting_period='2026-Q2'",
    )
    .fetch_one(&host.owner)
    .await?;
    owner(
        &host.bus,
        &host.ctx,
        "tax.commit",
        json!({"filingUnitId":unit,"sourceDocId":doc}),
    )
    .await?;
    let item: String = sqlx::query_scalar("SELECT i.id FROM fin_open_item i
        JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id AND j.document_id=i.source_document_id
        JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
        JOIN tax_event t ON t.org_id=i.org_id AND t.source_doc_id=i.source_document_id
        WHERE i.source_document_id=$1 AND i.item_kind='AR_ADVANCE' AND i.book_code='RSBU'
        AND i.orig_amount_minor=1 AND i.open_amount_minor=1 AND i.currency='RUB'
        AND i.orig_vat_minor=0 AND i.open_vat_minor=0 AND i.vat_entry_id IS NULL
        AND i.vat_subaccount_code IS NULL AND i.vat_rate_code='EXEMPT' AND i.vat_rate_num=0
        AND i.vat_rate_den=1 AND i.vat_rounding_mode='HALF_UP'
        AND t.pack_sha256=$2 AND t.taxability_reason='EXEMPT' AND t.event_status='COMMITTED'")
        .bind(doc.as_str()).bind(digest).fetch_one(&host.owner).await?;
    assert_eq!(receipt["advanceOpenItemId"], item);
    let before = state(&host).await?;
    for table in [
        "ru_vat_invoice",
        "ru_vat_advance_ledger",
        "ru_vat_sales_book",
        "ru_vat_purchase_book",
        "ru_vat_book_line_rate",
        "ru_vat_deduction_cap",
        "tax_entry_tag",
        "tax_ledger_entry",
    ] {
        assert_eq!(before[table].len(), 0, "{table}");
    }
    let mut tx = write(&host, &host.ctx).await?;
    let request = json!({"filingUnitId":unit,"sourceDocId":doc,"buyerPartyId":BUYER_PARTY,
        "contractId":BUYER_CONTRACT,"openItemId":item,"invoiceKind":"ADVANCE_ASCHF",
        "number":"EXEMPT-1","kvoCode":"02"});
    let err = ru_vat::command(
        tx.conn(),
        &host.ctx,
        "ru.vat.advance.open",
        &request,
        "exempt",
        now(),
    )
    .await
    .err()
    .ok_or("exempt advance accepted")?;
    assert_eq!(
        (err.status, err.code.as_str(), err.detail.as_str()),
        (
            422,
            MISMATCH,
            "rounded-zero advance requires authenticated capture evidence"
        )
    );
    tx.rollback().await?;
    assert_eq!(state(&host).await?, before);
    Ok(())
}

#[tokio::test]
async fn foreign_scope_cannot_read_or_claim_signed_advances() -> TestResult {
    let (host, _, _) = registered("advance_scope").await?;
    let ctx = &host.ctx;
    let sibling = TenantCtx {
        org_id: OrgId::generate(),
        ..ctx.clone()
    };
    let stranger = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        ..ctx.clone()
    };
    for actor in [&sibling, &stranger] {
        metadata_database::seed_pg_org_and_accounts(
            &host.owner,
            actor.tenant_id.as_str(),
            actor.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
    }
    let before = state(&host).await?;
    let (unit, invoice, item, doc): (String, String, String, String) = sqlx::query_as(
        "SELECT t.filing_unit_id,v.id,a.open_item_id,t.source_doc_id FROM ru_vat_advance_ledger a
        JOIN ru_vat_invoice v ON v.id=a.vat_invoice_id AND v.org_id=a.org_id
        JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id WHERE v.number='FB-1'",
    )
    .fetch_one(&host.owner)
    .await?;
    let mut body = posting(&DocumentId::parse(&doc)?, 1)?;
    body["targetAdvanceId"] = json!(item);
    for (actor, visible, expected) in [
        (ctx, 3_i64, "23503"),
        (&sibling, 0, "42501"),
        (&stranger, 0, "42501"),
    ] {
        let mut tx = write(&host, actor).await?;
        let counts: (i64, i64, i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM fin_open_item),(SELECT count(*) FROM ru_vat_advance_ledger),
            (SELECT count(*) FROM ru_vat_invoice),(SELECT count(*) FROM ru_vat_sales_book)")
            .fetch_one(tx.conn()).await?;
        assert_eq!(counts, (visible, visible, visible, visible));
        let guarded: bool = sqlx::query_scalar(
            "SELECT c.relforcerowsecurity AND row_security_active(c.oid)
            AND has_table_privilege(c.oid,'SELECT') AND has_table_privilege(c.oid,'INSERT')
            AND has_table_privilege(c.oid,'UPDATE') AND has_table_privilege(c.oid,'DELETE')
            AND EXISTS (SELECT FROM pg_policies WHERE schemaname='public' AND tablename=c.relname
             AND roles='{axioma_app}' AND permissive='PERMISSIVE' AND cmd='DELETE' AND qual='false')
            AND EXISTS (SELECT FROM pg_policies WHERE schemaname='public' AND tablename=c.relname
             AND roles='{axioma_app}' AND permissive='RESTRICTIVE' AND cmd='ALL'
             AND qual LIKE '%current_org_id()%' AND with_check=qual)
            AND EXISTS (SELECT FROM pg_policies WHERE schemaname='public' AND tablename=c.relname
             AND roles='{axioma_app}' AND permissive='PERMISSIVE' AND cmd='INSERT'
             AND with_check LIKE '%current_actor_id()%' AND with_check LIKE '%is_sandbox()%')
            FROM pg_class c WHERE c.oid='public.ru_vat_advance_ledger'::regclass",
        )
        .fetch_one(tx.conn())
        .await?;
        assert!(guarded);
        let update = sqlx::query(
            "UPDATE ru_vat_advance_ledger SET updated_at_ms=updated_at_ms WHERE org_id=$1",
        )
        .bind(ctx.org_id.as_str())
        .execute(tx.conn())
        .await?;
        assert_eq!(i64::try_from(update.rows_affected())?, visible);
        let deleted = sqlx::query("DELETE FROM ru_vat_advance_ledger WHERE org_id=$1")
            .bind(ctx.org_id.as_str())
            .execute(tx.conn())
            .await?;
        assert_eq!(deleted.rows_affected(), 0);
        if visible == 0 {
            let e = post(&mut tx, actor, &body, "foreign")
                .await
                .err()
                .ok_or("foreign item accepted")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (422, "aifina.ledger.foreign_scope_ref")
            );
            let e = ru_vat::command(
                tx.conn(),
                actor,
                "ru.vat.advance.open",
                &json!({
                "filingUnitId":unit,"openItemId":item,"sourceDocId":body["documentId"],
                "contractId":BUYER_CONTRACT,"buyerPartyId":BUYER_PARTY,"number":"FB-1",
                "invoiceKind":"ADVANCE_ASCHF","kvoCode":"02"}),
                "other-org",
                now(),
            )
            .await
            .err()
            .ok_or("foreign registration accepted")?;
            assert_eq!(
                (e.status, e.code.as_str()),
                (422, "aifina.tax.pack_not_installed")
            );
        }
        let err = sqlx::query("INSERT INTO ru_vat_advance_ledger
            (id,org_id,ledger_kind,vat_invoice_id,party_id,orig_vat_minor,open_vat_minor,updated_at_ms)
            VALUES($1,$2,'ISSUED_76VA',$3,$4,1,1,1)")
            .bind(TaxId::generate().as_str()).bind(ctx.org_id.as_str())
            .bind(TaxId::generate().as_str()).bind(BUYER_PARTY).execute(tx.conn()).await
            .err().ok_or("invalid ledger accepted")?;
        assert_eq!(
            err.as_database_error().and_then(|d| d.code()).as_deref(),
            Some(expected),
            "{err}"
        );
        tx.rollback().await?;
    }
    let mut tx = write(&host, ctx).await?;
    let other = TenantCtx {
        tenant_id: TenantId::generate(),
        ..ctx.clone()
    };
    let err = clear(
        &mut tx,
        &other,
        &json!({"advanceInvoiceId":invoice}),
        "unbound",
    )
    .await
    .err()
    .ok_or("tenant mismatch accepted")?;
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "axioma.authz.access_denied")
    );
    tx.rollback().await?;
    assert_eq!(state(&host).await?, before);
    Ok(())
}

async fn wait_for_block(host: &Host, blocked: i32, holder: i32) -> TestResult {
    timeout(Duration::from_secs(5), async {
        loop {
            let waiting: bool = sqlx::query_scalar(
                "SELECT $2=ANY(pg_blocking_pids($1)) AND EXISTS
                (SELECT FROM pg_locks WHERE pid=$1 AND locktype='advisory' AND NOT granted)",
            )
            .bind(blocked)
            .bind(holder)
            .fetch_one(&host.owner)
            .await?;
            if waiting {
                return Ok::<(), sqlx::Error>(());
            }
            tokio::task::yield_now().await;
        }
    })
    .await??;
    Ok(())
}

// Both sessions have observed the available cent. Hold the first transaction
// until PostgreSQL confirms the second writer is waiting on its advisory lock.
#[tokio::test]
async fn concurrent_writers_reread_the_last_gross_unit_under_lock() -> TestResult {
    let (host, _, _) = registered("advance_race").await?;
    let ctx = &host.ctx;
    let doc = document(&host, "EXEMPT_SALE", "WINNER", 1).await?;
    let other = document(&host, "EXEMPT_SALE", "CONTENDER", 1).await?;
    let mut first = write(&host, ctx).await?;
    let mut second = write(&host, ctx).await?;
    let available = async |tx: &mut TenantTx<'_>| {
        sqlx::query_as::<_,(i32,String,i64,String,String)>(
        "SELECT pg_backend_pid(),i.id,i.open_amount_minor,v.id,t.filing_unit_id
        FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
        JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id
        JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id WHERE v.number='FB-1'")
        .fetch_one(tx.conn()).await
    };
    let (pid, item, n, invoice, unit) = available(&mut first).await?;
    let (peer, seen, m, _, _) = available(&mut second).await?;
    assert_ne!(pid, peer);
    assert_eq!(item, seen);
    assert_eq!((n, m), (1, 1));
    let mut win = posting(&doc, 1)?;
    win["targetAdvanceId"] = json!(item);
    let mut lose = posting(&other, 1)?;
    lose["targetAdvanceId"] = json!(item);
    let raw = post(&mut first, ctx, &win, "winner")
        .await?
        .ok_or("no posting")?;
    let receipt: Value = serde_json::from_str(&raw)?;
    let batch = &receipt["batchIds"][0];
    let request = json!({"filingUnitId":unit,"sourceDocId":doc,"buyerPartyId":BUYER_PARTY,"contractId":BUYER_CONTRACT,
        "shipmentSfNo":"GROSS","salesKvo":"01","advanceDeductionKvo":"22","clearedAdvances":[
        {"advanceInvoiceId":invoice,"settlementBatchId":batch,"clearVat":{"minor":"0","currency":"RUB"}}]});
    let raw = clear(&mut first, ctx, &request, "gross")
        .await?
        .ok_or("missing gross link")?;
    let result: Value = serde_json::from_str(&raw)?;
    assert_eq!(
        result["advanceDeductedVat"],
        json!({"minor":"0","currency":"RUB"})
    );
    assert_eq!(result["purchaseBookRowIds"], json!([]));
    let barrier = Barrier::new(2);
    let commit = async {
        barrier.wait().await;
        wait_for_block(&host, peer, pid).await?;
        first.commit().await?;
        TestResult::Ok(())
    };
    let compete = async {
        barrier.wait().await;
        let err = post(&mut second, ctx, &lose, "contender")
            .await
            .err()
            .ok_or("double consumption")?;
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.ledger.invalid_target_open_item")
        );
        assert_eq!(available(&mut second).await?.2, 0);
        second.rollback().await?;
        TestResult::Ok(())
    };
    timeout(Duration::from_secs(12), async {
        tokio::try_join!(commit, compete)
    })
    .await??;
    let before = state(&host).await?;
    for (table, n) in [
        ("fin_settlement_batch", 1),
        ("fin_settlement_leg", 2),
        ("fin_open_item", 4),
        ("ru_vat_advance_clear", 0),
        ("ru_vat_purchase_book", 0),
        ("ru_vat_sales_book", 4),
        ("tax_event", 4),
    ] {
        assert_eq!(before[table].len(), n, "{table}");
    }
    let mut tx = write(&host, ctx).await?;
    let e = clear(&mut tx, ctx, &request, "second-claim")
        .await
        .err()
        .ok_or("duplicate gross link")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (422, MISMATCH, "settlement leg already consumed")
    );
    tx.rollback().await?;
    assert_eq!(state(&host).await?, before);
    Ok(())
}
