use super::*;
#[tokio::test]
async fn report_then_payout() -> Test {
    let _host = SELLER_HOST.lock().await;
    let (f, m) = (TaxFixture::new(true)?, |n| {
        WireMoney::new(n, CurrencyCode::RUB)
    });
    let fp = |k| fingerprint(&f.ctx.org_id, "WB", &["r1", k]);
    let (fs, fc, fpen) = (fp("s")?, fp("c")?, fp("p")?);
    let lines = vec![
        (
            vec!["r1".into(), "s".into()],
            serde_json::from_value(
                json!({"fingerprint":fs,"operation":"SALE","buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":m(61_000_000),"buyerPaid":m(61_000_000),"economicDate":DAY,"vatRateCode":"22/122"}),
            )?,
        ),
        (
            vec!["r1".into(), "c".into()],
            serde_json::from_value(
                json!({"fingerprint":fc,"operation":"COMMISSION","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(-5_000_000),"reward":m(5_000_000)}),
            )?,
        ),
        (
            vec!["r1".into(), "p".into()],
            serde_json::from_value(
                json!({"fingerprint":fpen,"operation":"PENALTY","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(-1_000_000)}),
            )?,
        ),
    ];
    let doc = f.stage("wb-r1", DAY, 55_000_000, lines).await?;
    let res = f.cmd(POST, "wb-r1", json!({"filingUnitId":f.unit,"wbNettingPeriod":"REPORT_WEEKLY","stockItems":{&fs:{"itemVariantId":f.variant}}}), "post-r1").await?;
    assert_eq!(res["postingStatus"], "POSTED");
    assert_eq!(
        f.q_i64(
            "SELECT sales_gross_minor FROM ru_vat_sales_book WHERE org_id=?1 AND kvo_code='26'"
        )?,
        61_000_000
    );
    assert_eq!(
        f.q_i64("SELECT vat_22_minor FROM ru_vat_sales_book WHERE org_id=?1 AND kvo_code='26'")?,
        11_000_000
    );
    assert_eq!(f.q_i64("SELECT l.nu_amount_minor FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id WHERE l.org_id=?1 AND e.book_code='RSBU' AND v.code='91.02' AND l.side='debit'")?, 0);
    assert_eq!(f.q_i64("SELECT l.amount_minor FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id WHERE l.org_id=?1 AND e.book_code='RSBU' AND v.code='45.01' AND l.side='credit'")?, 30_000_000);
    assert_eq!(
        f.q_i64("SELECT SUM(remaining_qty_micro) FROM inv_cost_lot_state WHERE org_id=?1")?,
        0
    );
    let (v51, v76): (String, String) = f.writer.with(|db| {
        Ok((
            db.query_row(
                "SELECT id FROM fin_account_version WHERE org_id=?1 AND code='51'",
                [f.ctx.org_id.as_str()],
                |r| r.get(0),
            )
            .map_err(invalid)?,
            db.query_row(
                "SELECT id FROM fin_account_version WHERE org_id=?1 AND code='76.09'",
                [f.ctx.org_id.as_str()],
                |r| r.get(0),
            )
            .map_err(invalid)?,
        ))
    })?;
    let bank_e = f.writer.with(|db| {
        let eid = JournalEntryId::generate();
        let mut fx = aifina_testkit::journal_fixture::JournalFixture::new(
            f.ctx.org_id.as_str(),
            f.ctx.actor_id.as_str(),
            eid.as_str(),
            DAY,
            &v51,
            &v76,
        );
        (fx.document, fx.statutory, fx.amount) = (Some(doc.clone()), true, 55_000_000);
        let mut p = fx.posting().map_err(invalid)?;
        for e in &mut p.entries {
            e.lines[1].leg.hot_slots.contract_id = Some(f.contract.clone());
        }
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(invalid)?;
        let raw = journal::dispatch(
            &tx,
            &f.ctx,
            "ledger.post_manual_memo",
            &json!(p),
            "bank-55",
            NOW,
        )?
        .ok_or_else(|| invalid("bank"))?;
        tx.commit().map_err(invalid)?;
        Ok(
            serde_json::from_str::<Value>(&raw).map_err(invalid)?["entryId"]
                .as_str()
                .ok_or_else(|| invalid("id"))?
                .to_owned(),
        )
    })?;
    let row_id = PrefixedUlid::generate("bnk")?;
    f.writer.with(|db| {
        let (org, c, a, imp) = (f.ctx.org_id.as_str(), PrefixedUlid::generate("bnk").map_err(invalid)?, PrefixedUlid::generate("acc").map_err(invalid)?, PrefixedUlid::generate("imp").map_err(invalid)?);
        let (h1, h2) = ("c".repeat(64), "d".repeat(64));
        db.execute_batch(&format!(
            "INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{org}','{c}','bank','vault:b');
             INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{org}','{a}','{c}','00000000000000000000','000000000','RUB');
             INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{org}','{imp}','{a}','{h1}','{DAY}','{DAY}');
             INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,journal_entry_id,counterparty_name,counterparty_inn,purpose) VALUES('{org}','{row_id}','{a}','{imp}','{DAY}',55000000,'RUB',1,0,'{h2}',0,'p1','POSTED_SETTLED','{bank_e}','WB','7721546864','Payout');"
        )).map_err(invalid)
    })?;
    let counts = || {
        Ok::<_, Box<dyn std::error::Error>>((
            f.q_i64("SELECT count(*) FROM tax_ledger_entry WHERE org_id=?1")?,
            f.q_i64("SELECT count(*) FROM inv_stock_movement WHERE org_id=?1")?,
            f.q_i64("SELECT count(*) FROM fin_posting_group WHERE org_id=?1")?,
        ))
    };
    assert_eq!(f.q_i64("SELECT SUM(sign*base_amount_minor) FROM tax_ledger_entry WHERE org_id=?1 AND entry_kind='TAX_OUTPUT'")?,61000000);
    let before = counts()?;
    for k in ["pay-1", "pay-2"] {
        f.cmd(PAYOUT, "wb-r1", json!({"bankStatementRowId": row_id}), k)
            .await?;
    }
    let view = f
        .writer
        .execute(
            &f.ctx,
            QueryRequest {
                view_key: GET.into(),
                filters: json!({"cabinetId":f.cab,"externalReportId":"wb-r1"}),
                limit: 10,
                cursor: None,
            },
        )
        .await?
        .data;
    assert_eq!(view["payout"]["status"], "MATCHED_ZERO_DELTA");
    assert_eq!(
        (
            view["payout"]["settled"]["minor"].as_str(),
            view["payout"]["residual"]["minor"].as_str()
        ),
        (Some("55000000"), Some("0"))
    );
    assert_eq!(before, counts()?);
    assert_eq!(f.q_i64("SELECT SUM(sign*base_amount_minor) FROM tax_ledger_entry WHERE org_id=?1 AND entry_kind='TAX_OUTPUT'")?,61000000);
    Ok(())
}
