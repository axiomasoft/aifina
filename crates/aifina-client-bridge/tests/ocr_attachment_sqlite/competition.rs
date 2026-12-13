use super::*;
use tokio::sync::Barrier;

async fn finish(core: &Core, ctx: &TenantCtx, n: usize, doc_id: usize) -> Res<(String, Change)> {
    let request = sync("DIADOC", n);
    send(core.settlement_ports().1, ctx, &request).await?;
    let bytes = format!("<Original id=\"{n}\"/>");
    let blob = core
        .statement_custody()
        .put_immutable_blob(
            &ctx.org_id,
            bytes.as_bytes(),
            "application/xml",
            &request.idempotency,
        )
        .await?;
    let event = serde_json::from_value(json!({"documentId":doc(doc_id),"participant":"supplier",
        "messageId":format!("message{n}"),"entityId":"title","state":"IN_RECEIVED_RAW",
        "custodyRefs":[blob.blob_ref]}))?;
    Ok((
        request.idempotency,
        Change::Finish {
            expected: None,
            next: None,
            events: vec![event],
            more: false,
        },
    ))
}

pub(super) async fn exercise(core: &Core, root: &Path, ctx: &TenantCtx) -> Res {
    let (host, bus, q, _) = core.settlement_ports();
    let cas = core.statement_custody();
    let store = core.edo_store();
    let tx = host.begin_immediate_write().await?;
    for (n, number, currency) in [
        (4, 778, "RUB"),
        (5, 779, "RUB"),
        (6, 780, "RUB"),
        (7, 781, "RUB"),
        (8, 782, "RUB"),
        (9, 775, "USD"),
        (10, 775, "RUB"),
    ] {
        tx.conn()?
            .execute_batch(&primary(n, number, 16, 24400000, 1, currency, PAID)?)?;
    }
    tx.commit()?;
    // A real EDO artifact targets the already confirmed scan by economic identity.
    let (key, change) = finish(core, ctx, 10, 10).await?;
    store.apply(ctx, &key, change).await?;
    // A later poll can deliver the same entity after it has moved to the scan's ID.
    let poll = sync("DIADOC", 11);
    send(bus, ctx, &poll).await?;
    let (_, redelivery) = finish(core, ctx, 10, 10).await?;
    store.apply(ctx, &poll.idempotency, redelivery).await?;
    let (key, change) = finish(core, ctx, 9, 9).await?;
    store.apply(ctx, &key, change).await?;
    let tx = host.begin_immediate_write().await?;
    let rows=tx.conn()?.prepare("SELECT i.id,i.currency_code,i.original_source,e.message_id
        FROM doc_primary_dedup_idx i JOIN doc_edo_envelope e ON e.org_id=i.org_id AND e.document_id=i.id
        WHERE i.org_id=?1 AND i.document_number='775' ORDER BY i.id")?.query_map([ORG],|r|r.try_into())?.collect::<Result<Vec<(String,String,String,String)>,_>>()?;
    assert_eq!(
        rows,
        [
            (doc(1), "RUB".into(), "EDO".into(), "message10".into()),
            (doc(9), "USD".into(), "EDO".into(), "message9".into())
        ]
    );
    tx.commit()?;
    // Keep an unrelated party's BEC hold across the EDO writer.
    let (key, change) = finish(core, ctx, 2, 2).await?;
    store.apply(ctx, &key, change).await?;
    let tx = host.begin_immediate_write().await?;
    let held:String=tx.conn()?.query_row("SELECT d.id FROM doc_attachment a JOIN doc_draft_entry d ON d.org_id=a.org_id AND d.id=a.draft_id
     WHERE a.org_id=?1 AND a.document_id=?2 AND d.bec_quarantine_flag=TRUE",[ORG,&doc(2)],|r|r.get(0))?;
    tx.commit()?;
    check(&draft(&q, ctx, &held).await?, OTHER, true)?;

    for n in 4..=8 {
        let first = confirm(
            scan(cas, root, ctx, &format!("first{n}"), PAID, 24400000).await?,
            n,
        );
        let gate = Barrier::new(2);
        let run = async |c: &Call| {
            gate.wait().await;
            send(bus, ctx, c).await
        };
        let (key, change) = finish(core, ctx, n, n).await?;
        let mut attached = 1;
        match n {
            4 => {
                send(bus, ctx, &first).await?;
                store.apply(ctx, &key, change).await?;
            }
            5 => {
                attached = 0;
                store.apply(ctx, &key, change).await?;
                denied(send(bus, ctx, &first).await, 409, DUP)?;
            }
            6 | 7 => {
                let mut second = confirm(
                    scan(
                        cas,
                        root,
                        ctx,
                        if n == 6 { "first6" } else { "different" },
                        PAID,
                        24400000,
                    )
                    .await?,
                    n,
                );
                second.idempotency.push_str("-writer");
                let (a, b) = tokio::join!(run(&first), run(&second));
                if n == 6 {
                    let (a, b) = (a?, b?);
                    assert_eq!(result_id(&a)?, result_id(&b)?);
                    assert_ne!(a.cmd_receipt_id, b.cmd_receipt_id);
                } else {
                    assert_ne!(a.is_ok(), b.is_ok());
                    denied(if a.is_err() { a } else { b }, 409, DUP)?;
                }
                store.apply(ctx, &key, change).await?;
            }
            _ => {
                let (a, b) = tokio::join!(run(&first), async {
                    gate.wait().await;
                    store.apply(ctx, &key, change).await
                });
                b?;
                if a.is_err() {
                    attached = 0;
                    denied(a, 409, DUP)?;
                }
            }
        }
        let tx = host.begin_immediate_write().await?;
        let counts:(i64,i64,i64,i64)=tx.conn()?.query_row("SELECT
            (SELECT COUNT(*) FROM doc_primary_dedup_idx WHERE org_id=?1 AND id=?2 AND original_source='EDO'),
            (SELECT COUNT(*) FROM doc_attachment WHERE org_id=?1 AND document_id=?2),
            (SELECT COUNT(*) FROM doc_edo_envelope e JOIN doc_edo_artifact a USING(org_id,id) WHERE e.org_id=?1 AND e.document_id=?2 AND a.edo_state='IN_RECEIVED_RAW'),
            (SELECT COUNT(*) FROM fin_journal_entry WHERE org_id=?1)",[ORG,&doc(n)],|r|r.try_into())?;
        assert_eq!(counts, (1, attached, 1, 0));
        tx.commit()?;
    }
    Ok(())
}

pub(super) async fn posting(core: &Core, root: &Path, ctx: &TenantCtx) -> Res {
    let (host, bus, _, _) = core.settlement_ports();
    let tx = host.begin_immediate_write().await?;
    let seed = include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql");
    tx.conn()?.execute_batch(
        &seed
            .split_once("INSERT INTO doc_header")
            .ok_or("register seed")?
            .0
            .replace("{org}", ORG),
    )?;
    tx.commit()?;
    let mut create: serde_json::Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/create.json"
    ))?;
    create["document"]["header"]["id"] = json!(doc(88));
    create["document"]["advance_invoices"] = json!([]);
    create["renderData"]["supplierPartyId"] = json!(PAID);
    send(
        bus,
        ctx,
        &Call::new("docs.create_primary", "primary", create),
    )
    .await?;
    let c = confirm(
        scan(core.statement_custody(), root, ctx, "invoice", PAID, 14884).await?,
        88,
    );
    send(bus, ctx, &c).await?;
    let (key, change) = finish(core, ctx, 88, 88).await?;
    let store = core.edo_store();
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("CREATE TEMP TRIGGER stop_edo AFTER INSERT ON doc_edo_artifact BEGIN SELECT RAISE(ABORT,'cut'); END;")?;
    tx.commit()?;
    denied(
        store.apply(ctx, &key, change).await,
        500,
        "aifina.tax.storage_error",
    )?;
    let tx = host.begin_immediate_write().await?;
    let state: (String, i64, String) = tx.conn()?.query_row(
        "SELECT original_source,
        (SELECT COUNT(*) FROM doc_edo_envelope WHERE org_id=?1 AND document_id=?2),
        (SELECT state FROM doc_edo_delivery WHERE org_id=?1 AND delivery_key=?3)
        FROM doc_primary_dedup_idx WHERE org_id=?1 AND id=?2",
        [ORG, &doc(88), &key],
        |r| r.try_into(),
    )?;
    assert_eq!(state, ("SCAN".into(), 0, "PENDING".into()));
    tx.conn()?.execute_batch("DROP TRIGGER stop_edo")?;
    tx.commit()?;
    let (_, retry) = finish(core, ctx, 88, 88).await?;
    store.apply(ctx, &key, retry).await?;

    let gate = Barrier::new(2);
    let post = async |tag: &str| {
        let mut v: serde_json::Value = serde_json::from_str(include_str!(
            "../../../aifina-testkit/fixtures/primary_document/post.json"
        ))
        .expect("post");
        v["docId"] = json!(doc(88));
        gate.wait().await;
        send(bus, ctx, &Call::new("docs.post_primary", tag, v)).await
    };
    let (a, b) = tokio::join!(post("post-a"), post("post-b"));
    let (ok, bad) = if a.is_ok() { (a?, b) } else { (b?, a) };
    assert_eq!(result_id(&ok)?, doc(88));
    denied(bad, 409, "aifina.ledger.draft_revision_conflict")?;
    Ok(())
}

pub(super) async fn verify_post(core: &Core) -> Res {
    let tx = core.settlement_ports().0.begin_immediate_write().await?;
    let outcome:(i64,i64,i64,String,i64)=tx.conn()?.query_row("SELECT COUNT(*),SUM(m.qty_micro),SUM(m.amount_minor),MIN(h.currency),
        (SELECT COUNT(*) FROM local_cmd_receipt WHERE org_id=?1 AND command_type='docs.post_primary')
        FROM accum_generic_movement m JOIN doc_header h ON h.org_id=m.org_id AND h.id=m.recorder_doc_id
        JOIN doc_primary_dedup_idx d ON d.org_id=h.org_id AND d.id=h.id
        WHERE h.org_id=?1 AND h.id=?2 AND h.status='POSTED' AND d.original_source='EDO' AND d.document_number='412'",
        [ORG,&doc(88)],|r|r.try_into())?;
    assert_eq!(outcome, (1, 2_000_000, 12200, "RUB".into(), 1));
    tx.commit()?;
    Ok(())
}
