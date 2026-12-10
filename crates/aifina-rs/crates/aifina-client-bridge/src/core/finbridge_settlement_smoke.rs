use super::*;
use crate::core::LocalCoreEngine;
use aifina_core::TenantCtx;
use aifina_store_sqlite::standalone_db_opener::LocalImmediateTx;
use aifina_testkit::vat_scenario::fixtures::{BUYER_CONTRACT, BUYER_PARTY};
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) fn position(tx: &LocalImmediateTx, ref_id: &str) -> TestResult<(i64, i64, i64, i64)> {
    Ok(tx.conn()?.query_row("SELECT i.orig_amount_minor,i.open_amount_minor,i.orig_vat_minor,i.open_vat_minor
        FROM fin_open_item i JOIN fin_journal_entry j ON j.org_id=i.org_id AND j.id=i.source_entry_id
        JOIN finbridge_inbox_fact f ON f.org_id=j.org_id AND f.posting_group_id=j.posting_group_id
        JOIN finbridge_balance b ON b.tenant_id=f.tenant_id AND b.org_id=f.org_id AND b.source_fact_ref=f.source_fact_ref
            AND b.balance_kind='LOT' AND b.gross_minor=i.open_amount_minor AND b.vat_minor=i.open_vat_minor
        JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.open_vat_minor=i.open_vat_minor
        WHERE f.source_fact_ref=?1 AND i.item_kind='AR_ADVANCE'",[ref_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?)
}
fn counts(tx: &LocalImmediateTx) -> TestResult<Vec<i64>> {
    let mut query = tx
        .conn()?
        .prepare(include_str!("finbridge_settlement_counts.sql"))?;
    Ok(query
        .query_map([], |r| r.get(0))?
        .collect::<Result<_, _>>()?)
}

pub(super) async fn lifecycle(
    engine: &LocalCoreEngine,
    ctx: &TenantCtx,
    service: &Arc<Service>,
    signer: &SigningKey,
    mixed: bool,
) -> TestResult {
    let bus = engine.command_bus.as_ref();
    let dispatch = async |payload: Value| -> Result<Value, aifina_core::ProblemDetails> {
        Ok(service.dispatch(bus, ctx, INGEST, payload).await?.data)
    };
    let owner = engine.local_tenant_context(CommandReceiptId::generate())?;
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let org = ctx.org_id.as_str();
    let docs = documents(mixed);
    let ship = &docs[0].0;
    for (doc, (kind, num, external, day, amount, vat)) in &docs {
        db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id,direction_id) VALUES(?1,?2,1,?3,?4,1,?5,'POSTED','RUB',?6,?7,'finbridge','{\"articleId\":\"art_01J00000000000000000000002\"}',1,'operator',1,?8,?9,?10)",(doc.as_str(),org,kind,num,day,amount,vat,BUYER_PARTY,BUYER_CONTRACT,"dir_01J00000000000000000000002"))?;
        db.execute("INSERT INTO ext_identity_link(id,org_id,external_system,entity_kind,external_id,internal_id,created_at) VALUES(?1,?2,'BILLIUM','document',?3,?4,1)",(aifina_core::PrefixedUlid::generate("ext")?.as_str(),org,external,doc.as_str()))?;
    }
    if service.simplified_tax {
        db.execute_batch(include_str!("finbridge_settlement_cash_setup.sql"))?;
        db.execute_batch(include_str!("finbridge_july_cash.sql"))?;
    }
    let tiny = source(&delivery(signer, 0, |_| {}));
    assert_eq!(position(&tx, &tiny)?, (1, 1, 0, 0));
    tx.commit()?;
    let mut after = 10402;
    let mut refs = vec![
        json!({"docDate":"2026-04-02","docNo":"FB-1","sourceFactRef":tiny,"settledGrossMinor":"1","vatRateCode":"VAT_22_122"}),
    ];
    if mixed {
        let payment = second_capture(signer, after);
        refs.push(json!({"docDate":"2026-04-03","docNo":"FB-2","sourceFactRef":source(&payment),"settledGrossMinor":"122","vatRateCode":"VAT_22_122"}));
        if service.simplified_tax {
            assert_eq!(dispatch(payment).await?["outcome"], "POSTED");
        } else {
            // Restore the frozen producer's numeric Single proof into a real OPEN.
            // Replay posts the capture; invoice settlement must later reread the same WORM row.
            let stream = service
                .inspect(&NativeSemanticQuery(engine.host.clone()), ctx, json!({}))
                .await?
                .data["streamId"]
                .as_str()
                .unwrap()
                .to_owned();
            let mut proof = payment;
            proof["after"] = json!(after);
            let f: Value = serde_json::from_str(proof["body"].as_str().unwrap())?;
            let reference = f["sourceFactRef"].as_str().unwrap();
            let digest = "sha256:3e2355c7145ff53a53fb52e168b4f5d9c0eafb592ebc95c4f1318f2796db4786";
            let tx = engine.host.begin_immediate_write().await?;
            let opening = super::delivery_tests::legacy::restore_opening(
                &tx,
                ctx,
                &stream,
                &f,
                &canonicalize_jcs_string(&proof)?,
                aifina_store_sqlite::adapters::finbridge::QuarantineIdentity::Economic(
                    reference, digest,
                ),
            )
            .await?;
            tx.commit()?;
            let result = service
                .dispatch(
                    bus,
                    ctx,
                    REPLAY,
                    json!({"opening":opening,"attempt":CommandReceiptId::generate()}),
                )
                .await?;
            assert_eq!(result.data["outcome"], "POSTED");
        }
        after += 1;
    }
    let invoice =
        |after, changed| invoice_fact(signer, mixed, service.simplified_tax, &refs, after, changed);
    let invoice_ref = source(&invoice(after, false));
    let allocation =
        |after, index: usize| allocation_fact(signer, &refs, &invoice_ref, after, index);
    let pending = dispatch(allocation(after, 0)).await?;
    assert_eq!(pending["outcome"], "QUARANTINED");
    after += 1;
    assert_eq!(dispatch(invoice(after, false)).await?["outcome"], "POSTED");
    after += 1;
    let tx = engine.host.begin_immediate_write().await?;
    let pins: String = tx.conn()?.query_row(
        "SELECT vat_rule_jcs FROM finbridge_inbox_fact WHERE source_fact_ref=?1",
        [&tiny],
        |r| r.get(0),
    )?;
    assert_eq!(position(&tx, &tiny)?, (1, 1, 0, 0));
    tx.conn()?.execute(
        "UPDATE tax_pack_install SET status='SUPERSEDED' WHERE status='ACTIVE'",
        [],
    )?;
    let before = counts(&tx)?;
    tx.commit()?;
    for target in [
        "BEFORE INSERT ON finbridge_inbox_fact",
        "BEFORE UPDATE ON finbridge_stream",
    ] {
        let tx = engine.host.begin_immediate_write().await?;
        tx.conn()?.execute_batch(&format!("CREATE TRIGGER reject_settlement {target} BEGIN SELECT RAISE(ABORT,'rollback settlement'); END;"))?;
        tx.commit()?;
        let e = dispatch(allocation(after, 0)).await.unwrap_err();
        assert!(e.detail.contains("rollback settlement"), "{e:?}");
        let tx = engine.host.begin_immediate_write().await?;
        assert_eq!(counts(&tx)?, before);
        assert_eq!(position(&tx, &tiny)?, (1, 1, 0, 0));
        tx.conn()?.execute_batch("DROP TRIGGER reject_settlement")?;
        tx.commit()?;
    }
    for (field, wrong) in [
        ("billiumLegalDocId", json!("9007199254741207")),
        ("advancePaymentRefs", json!([invoice_ref])),
    ] {
        let wrong = signed_fact(signer, after, 5, |f| {
            f["originalFactRef"] = json!(invoice_ref);
            f["advancePaymentRefs"] = json!([tiny]);
            f["money"]["amount"] = json!("0.01");
            f["cursorSeq"] = json!((after + 1).to_string());
            change_identity(f, "alloc_01JEF962K6L7M8N9P0Q1R2S3V0");
            f["taxContext"]["vatRateCode"] = json!("VAT_22_122");
            f[field] = wrong;
        });
        assert!(dispatch(wrong).await.is_err());
    }
    let mut successor = super::service(ctx, signer);
    let next = Arc::get_mut(&mut successor).unwrap();
    next.simplified_tax = service.simplified_tax;
    next.vat_rules.insert(
        "STANDARD_TAXABLE".into(),
        BTreeMap::from([("ru.vat.5_105.advance".into(), vec!["VAT_5_105".into()])]),
    );
    for outcome in ["POSTED", "ALREADY_RESOLVED"] {
        let replay =
            json!({"opening":pending["aggregateId"],"attempt":CommandReceiptId::generate()});
        assert_eq!(
            successor.dispatch(bus, ctx, REPLAY, replay).await?.data["outcome"],
            outcome
        );
    }
    if mixed {
        assert_eq!(dispatch(allocation(after, 1)).await?["outcome"], "POSTED");
        after += 1;
    }
    let tx = engine.host.begin_immediate_write().await?;
    assert_eq!(position(&tx, &tiny)?, (1, 0, 0, 0));
    let (payments,shipping,sfs,col):(String,String,String,String)=tx.conn()?.query_row("SELECT v.line_5_payment_docs_jcs,v.line_5a_shipping_docs_jcs,v.line_5b_advance_sf_jcs,s.col_11a_advance_sf_line5b FROM ru_vat_invoice v JOIN ru_vat_sales_book s ON s.vat_invoice_id=v.id WHERE v.number='SHIP-1'",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    assert!(payments.contains(&tiny));
    assert!(shipping.contains(ship.as_str()));
    assert!(sfs.contains("FB-1"));
    assert!(col.contains("FB-1 от 2026-04-02"));
    let purchase:i64=tx.conn()?.query_row("SELECT COUNT(*) FROM ru_vat_purchase_book WHERE kvo_code='22' AND deductible_vat_minor=22 AND purchase_gross_minor=122 AND col_7a_shipment_sf_ref='SHIP-1 от 2026-04-05'",[],|r|r.get(0))?;
    assert_eq!(purchase, i64::from(mixed));
    let reused: String =
        tx.conn()?
            .query_row(include_str!("finbridge_reused_clear.sql"), [org], |r| {
                r.get(0)
            })?;
    tx.commit()?;
    let claim = aifina_ports::CommandEnvelope {
        command_key: "ru.vat.advance.clear".into(),
        idempotency_key: "reused-settlement-leg".into(),
        payload: serde_json::from_str(&reused)?,
    };
    let error = bus.dispatch(&owner, claim).await.unwrap_err();
    assert_eq!(error.status, 409);
    assert!(error.detail.contains("shipment already issued"));
    assert_eq!(
        dispatch(invoice(after, false)).await?["outcome"],
        "DUPLICATE"
    );
    after += 1;
    assert_eq!(
        dispatch(invoice(after, true)).await?["outcome"],
        "QUARANTINED"
    );
    after += 1;
    let reversal =
        |after, index| reversal_fact(signer, &source(&allocation(1, index)), after, index);
    for i in 0..refs.len() {
        assert_eq!(dispatch(reversal(after, i)).await?["outcome"], "POSTED");
        after += 1;
        assert_eq!(dispatch(reversal(after, i)).await?["outcome"], "DUPLICATE");
        after += 1;
    }
    let tx = engine.host.begin_immediate_write().await?;
    assert_eq!(position(&tx, &tiny)?, (1, 1, 0, 0));
    let restored: i64 = tx.conn()?.query_row(
        "SELECT COUNT(*) FROM ru_vat_sales_book WHERE kvo_code='21' AND vat_22_minor=22",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(restored, i64::from(mixed));
    let mismatched:i64=tx.conn()?.query_row("SELECT COUNT(*) FROM finbridge_inbox_fact WHERE fact_kind IN ('allocation.applied','allocation.reversed') AND vat_rule_jcs<>?1",[&pins],|r|r.get(0))?;
    assert_eq!(mismatched, 0);
    tx.conn()?.execute(
        "UPDATE tax_pack_install SET status='ACTIVE' WHERE status='SUPERSEDED'",
        [],
    )?;
    tx.commit()?;
    if service.simplified_tax {
        for (_, (_, number, doc, date, ..)) in &docs {
            let (payment, amount) = match *number {
                "FB-3" => ("pay_01JEF901A2B3C4D5E6F7G8H9J2", "256200000.00"),
                "FB-4" => ("pay_01JEF901A2B3C4D5E6F7G8H9J3", "1.22"),
                _ => continue,
            };
            let later = delivery(signer, after, |f| {
                change_identity(f, payment);
                f["money"]["amount"] = json!(amount);
                f["billiumLegalDocId"] = json!(doc);
                f["economicDate"] = json!(date);
                f["cursorSeq"] = json!((after + 1).to_string());
            });
            assert_eq!(dispatch(later).await?["outcome"], "POSTED");
            after += 1;
        }
    }
    let refund = signed_fact(signer, after, 1, |f| {
        f["cursorSeq"] = json!((after + 1).to_string());
        f["money"]["amount"] = json!("0.01");
        f["economicDate"] = json!("2026-04-10");
    });
    assert_eq!(dispatch(refund).await?["outcome"], "POSTED");
    let tx = engine.host.begin_immediate_write().await?;
    assert_eq!(position(&tx, &tiny)?, (1, 0, 0, 0));
    assert_eq!(
        tx.conn()?
            .query_row("SELECT COUNT(*) FROM ru_vat_purchase_book", [], |r| r
                .get::<_, i64>(0))?,
        i64::from(mixed)
    );
    if service.simplified_tax {
        let totals = include_str!("finbridge_refund_totals.sql");
        let booked: (i64, i64, i64) = tx.conn()?.query_row(totals, [org], |r| r.try_into())?;
        assert_eq!(booked, (-1, 28_400_020_100, 49_400_020_100));
    }
    tx.commit()?;
    if mixed {
        after += 1;
        let positive_refund = signed_fact(signer, after, 1, |f| {
            change_identity(f, "ref_01JEF902A2B3C4D5E6F7G8H9J3");
            f["originalFactRef"] = refs[1]["sourceFactRef"].clone();
            f["cursorSeq"] = json!((after + 1).to_string());
            f["money"]["amount"] = json!("1.22");
            f["economicDate"] = json!("2026-04-10");
            f["settlementChannel"] = json!("sbp");
            f["billiumLegalDocId"] = json!("9007199254741208");
        });
        assert_eq!(dispatch(positive_refund).await?["outcome"], "POSTED");
        let tx = engine.host.begin_immediate_write().await?;
        assert_eq!(
            position(&tx, refs[1]["sourceFactRef"].as_str().unwrap())?,
            (122, 0, 22, 0)
        );
        assert_eq!(tx.conn()?.query_row("SELECT COUNT(*) FROM ru_vat_purchase_book WHERE kvo_code='22' AND deductible_vat_minor=22 AND col_7a_shipment_sf_ref IS NULL",[],|r|r.get::<_,i64>(0))?,1);
        let missing: i64 = tx.conn()?.query_row(
            include_str!("finbridge_settlement_pairs.sql"),
            [service.simplified_tax],
            |r| r.get(0),
        )?;
        assert_eq!(
            missing, 0,
            "missing settlement correspondence in shipped charts"
        );
        if service.simplified_tax {
            assert_eq!(tx.conn()?.query_row("SELECT income_gr4_minor FROM ru_usn_kudir_entry WHERE primary_doc_ref_text='RF-2' AND expense_gr5_minor=0",[],|r|r.get::<_,i64>(0))?,-100);
        }
        tx.commit()?;
    }
    Ok(())
}
