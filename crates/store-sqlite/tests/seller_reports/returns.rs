use super::*;

fn money(n: i64) -> WireMoney {
    WireMoney::new(n, CurrencyCode::RUB)
}

impl TaxFixture {
    fn read<T: rusqlite::types::FromSql>(&self, sql: &str) -> Test<T> {
        Ok(self.writer.with(|db| {
            db.query_row(sql, [self.ctx.org_id.as_str()], |r| r.get(0))
                .map_err(invalid)
        })?)
    }
    fn execute(&self, sql: &str) -> Test {
        Ok(self
            .writer
            .with(|db| db.execute_batch(sql).map_err(invalid))?)
    }
    async fn report(&self, id: &str, date: &str, values: Vec<Value>) -> Test<Value> {
        let mut lines = Vec::new();
        let mut ctrl = 0i64;
        let mut body = json!({"filingUnitId":self.unit,"stockItems":{}});
        for (i, mut v) in values.into_iter().enumerate() {
            let part = i.to_string();
            let fp = fingerprint(&self.ctx.org_id, "WB", &[id, &part])?;
            v["fingerprint"] = json!(fp);
            body["stockItems"][&fp] = json!({"itemVariantId":self.variant});
            let line: ReportLine = serde_json::from_value(v)?;
            ctrl = ctrl
                .checked_add(line.net_for_pay.minor)
                .ok_or("control overflow")?;
            lines.push((vec![id.into(), part], line));
        }
        self.stage(id, date, ctrl, lines).await?;
        Ok(body)
    }
}

#[tokio::test]
async fn shared_origin_residual() -> Test {
    let _host = SELLER_HOST.lock().await;
    for (segment, kvo) in [("B2C_KVO26", "17"), ("B2B_UPD_KVO01", "18")] {
        let f = TaxFixture::with_lot(true, 3000000, 100)?;
        let org = f.ctx.org_id.as_str();
        let unit = f.unit.as_str();
        let lattice = TaxId::generate();
        f.execute(&format!("UPDATE tax_regime SET code='ru_usn_vat_5',deduction_mode='NO_CREDIT' WHERE org_id='{org}';
          INSERT INTO ru_usn_kudir_lot_lattice(org_id,id,filing_unit_id,root_cost_lot_id,item_variant_id,currency_code,paid_on,expense_category,received_on,is_received_in_stock,qty_rec_micro,sold_qty_cum_micro,written_off_qty_micro,cost_net_minor,input_vat_minor,gross_tot_minor,paid_cum_minor,recognized_net_cum_minor,recognized_vat_cum_minor,vat_kudir_mode)
          SELECT org_id,'{lattice}','{unit}',root_lot_id,item_variant_id,currency,'2026-04-02','GOODS_RESALE',orig_acquisition_date,1,orig_qty_micro,0,0,orig_cost_minor,0,orig_cost_minor,60,0,0,'SEPARATE_KUDIR_LINE' FROM inv_cost_lot_state WHERE org_id='{org}'"))?;
        let mut sale = json!({"operation":"SALE","buyerSegment":segment,"qtyMicro":"3000000","netForPay":money(315),"buyerPaid":money(315),"economicDate":DAY,"vatRateCode":"5/105","taxRegimeAtSale":"USN_5"});
        if kvo == "18" {
            sale["buyerTaxId"] = json!("7707083893");
        }
        let body = f.report("sale", DAY, vec![sale]).await?;
        f.cmd(POST, "sale", body, "sale-post").await?;
        assert_eq!(f.q_i64("SELECT vat_5_minor FROM ru_vat_sales_book WHERE org_id=?1 AND sales_gross_minor=315 AND vat_22_minor=0")?,15);
        assert_eq!(f.q_i64("SELECT expense_gr5_minor FROM ru_usn_kudir_entry WHERE org_id=?1 AND entry_category='GOODS_COST_PP23'")?,60);
        let next = TaxId::generate();
        f.execute(&format!("INSERT INTO tax_regime(id,created_at,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,code,name,tax_family,accounting_basis,deduction_mode,filing_cadence,valid_from,recorded_at_ms,config_json)
           SELECT '{next}',1,name_i18n,payer_kinds,compatible_with,org_id,pack_install_id,jurisdiction_id,'ru_usn_vat_general',name,tax_family,accounting_basis,'FULL_CREDIT',filing_cadence,'2026-04-12',2,config_json FROM tax_regime WHERE org_id='{org}';
           UPDATE tax_regime SET valid_to='2026-04-12' WHERE org_id='{org}' AND code='ru_usn_vat_5';
           UPDATE tax_filing_unit SET regime_id='{next}' WHERE org_id='{org}' AND id='{unit}';"))?;
        let origin: String =
            f.read("SELECT id FROM mkt_seller_report_line WHERE org_id=?1 AND op_kind='SALE'")?;
        let ret = || json!({"operation":"RETURN","buyerSegment":segment,"qtyMicro":"-1000000","netForPay":money(-105),"buyerPaid":money(-105),"saleEconomicDate":DAY,"vatRateCode":"5/105","taxRegimeAtSale":"USN_5","originLineId":origin});
        let mut wrong = ret();
        wrong["vatRateCode"] = json!("22/122");
        let body = f.report("repriced", "2026-04-14", vec![wrong]).await?;
        let err = f
            .cmd(POST, "repriced", body, "repriced")
            .await
            .err()
            .ok_or("expected rejection")?;
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.validation.invalid_payload", 422)
        );
        let body = f
            .report("partial", "2026-04-15", vec![ret(), ret()])
            .await?;
        f.cmd(POST, "partial", body, "partial-post").await?;
        assert_eq!(
            f.q_i64(
                "SELECT count(*) FROM inv_cost_lot_state WHERE org_id=?1 AND orig_cost_minor=33"
            )?,
            2
        );
        assert_eq!(f.q_i64("SELECT expense_gr5_minor FROM ru_usn_kudir_entry WHERE org_id=?1 AND operation_date='2026-04-15'")?,-27);
        let body = f.report("excess", "2026-04-16", vec![ret(), ret()]).await?;
        let err = f
            .cmd(POST, "excess", body, "excess")
            .await
            .err()
            .ok_or("expected rejection")?;
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.validation.invalid_payload", 422)
        );
        assert!(err.detail.contains("exceeds original take"));
        assert_eq!(
            f.q_i64("SELECT SUM(remaining_cost_minor) FROM inv_cost_lot_state WHERE org_id=?1")?,
            66
        );
        let mut inflated = ret();
        inflated["buyerPaid"] = json!(money(-122));
        let body = f.report("inflated", "2026-04-17", vec![inflated]).await?;
        let err = f
            .cmd(POST, "inflated", body, "inflated")
            .await
            .err()
            .ok_or("accepted excess VAT")?;
        assert_eq!(
            (err.code.as_str(), err.status, err.detail.as_str()),
            (
                "aifina.validation.invalid_payload",
                422,
                "return exceeds original gross or tax"
            )
        );
        let body = f.report("final", "2026-04-18", vec![ret()]).await?;
        f.cmd(POST, "final", body, "final-post").await?;
        assert_eq!(
            f.q_i64(
                "SELECT count(*) FROM inv_cost_lot_state WHERE org_id=?1 AND orig_cost_minor=34"
            )?,
            1
        );
        assert_eq!(
            f.q_i64("SELECT SUM(remaining_cost_minor) FROM inv_cost_lot_state WHERE org_id=?1")?,
            100
        );
        assert_eq!(
            f.q_i64("SELECT SUM(remaining_qty_micro) FROM inv_cost_lot_state WHERE org_id=?1")?,
            3000000
        );
        assert_eq!(f.q_i64("SELECT expense_gr5_minor FROM ru_usn_kudir_entry WHERE org_id=?1 AND operation_date='2026-04-18'")?,-33);
        assert_eq!(f.q_i64("SELECT count(*) FROM ru_usn_kudir_lot_lattice WHERE org_id=?1 AND sold_qty_cum_micro=0 AND recognized_net_cum_minor=0 AND lattice_rev=4")?,1);
        assert_eq!(
            f.q_i64("SELECT SUM(sign*tax_amount_minor) FROM tax_ledger_entry WHERE org_id=?1")?,
            0
        );
        assert_eq!(
            f.q_i64("SELECT count(*) FROM ru_vat_sales_book WHERE org_id=?1")?,
            1
        );
        assert_eq!(f.q_i64(&format!("SELECT count(*) FROM tax_ledger_entry t JOIN tax_entry_tag g ON g.org_id=t.org_id AND g.ledger_entry_id=t.id WHERE t.org_id=?1 AND g.tag_code='KVO:{kvo}' AND g.tag_sign=-1 AND entry_kind='TAX_INPUT' AND sign=-1 AND tax_amount_minor=5 AND base_amount_minor=105 AND json_extract(metadata_json,'$.kvo')='{kvo}'"))?,3);
    }
    Ok(())
}

#[tokio::test]
async fn retained_sale_and_loss() -> Test {
    let _host = SELLER_HOST.lock().await;
    use aifina_ports::{CustodyBlobRef, FileCustodyPort};
    let mut f = TaxFixture::new(true)?;
    f.omit_buyer_paid = true;
    let sale = json!({"operation":"SALE","buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":money(122),"buyerPaid":money(122),"economicDate":DAY,"vatRateCode":"22/122"});
    let mut post = f.report("legacy", DAY, vec![sale]).await?;
    let recovered = |id: &str, amount| -> Test<Value> {
        let fp = fingerprint(&f.ctx.org_id, "WB", &[id, "0"])?;
        Ok(
            json!([{"fingerprint":fp,"operation":"SALE","buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":money(amount),"buyerPaid":money(122),"economicDate":DAY,"vatRateCode":"22/122"}]),
        )
    };
    for (i, (facts, code, status)) in [
        (json!([]), "aifina.tax.component_failed", 422),
        (recovered("other", 122)?, "aifina.tax.component_failed", 422),
        (
            recovered("legacy", 121)?,
            "aifina.validation.invalid_payload",
            409,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let mut bad = json!({"filingUnitId":f.unit,"recoveredLines":facts});
        bad["stockItems"] = json!(post["stockItems"]);
        let err = f
            .cmd(POST, "legacy", bad, &format!("invalid-{i}"))
            .await
            .err()
            .ok_or("expected rejection")?;
        assert_eq!((err.code.as_str(), err.status), (code, status), "{err:?}");
        assert_eq!(
            f.q_i64("SELECT count(*) FROM tax_event WHERE org_id=?1")?,
            0
        );
    }
    let blob = CustodyBlobRef(f.read("SELECT custody_ref FROM mkt_seller_report WHERE org_id=?1")?);
    let bytes = f
        .cas
        .get_blob_stream(&f.ctx.org_id, &blob, None, None)
        .await?;
    let (_, _, facts): (String, i64, Vec<ReportLine>) = serde_json::from_slice(&bytes)?;
    post["recoveredLines"] = json!(facts);
    f.cmd(POST, "legacy", post, "recovered").await?;
    assert_eq!(
        f.q_i64("SELECT vat_22_minor FROM ru_vat_sales_book WHERE org_id=?1")?,
        22
    );
    let f = TaxFixture::new(true)?;
    let loss = json!({"operation":"LOSS_COMPENSATION","buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":money(40000000)});
    let body = f.report("loss", DAY, vec![loss]).await?;
    f.cmd(POST, "loss", body, "loss-post").await?;
    assert_eq!(
        f.q_i64("SELECT COUNT(*) FROM ru_vat_sales_book WHERE org_id=?1")?,
        0
    );
    assert_eq!(f.q_i64("SELECT COUNT(*) FROM tax_ledger_entry WHERE org_id=?1 AND base_amount_minor=40000000 AND tax_amount_minor=0 AND entry_kind='TAX_BASE'")?,1);
    for (account, side, value) in [
        ("94", "debit", 30000000),
        ("45.01", "credit", 30000000),
        ("76.02", "debit", 40000000),
        ("91.01", "credit", 40000000),
    ] {
        assert_eq!(f.q_i64(&format!("SELECT SUM(l.amount_minor) FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id WHERE l.org_id=?1 AND e.book_code='RSBU' AND v.code='{account}' AND l.side='{side}'"))?,value);
    }
    Ok(())
}
