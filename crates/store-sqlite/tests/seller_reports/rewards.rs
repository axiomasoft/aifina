use super::*;
#[tokio::test]
async fn monthly_close_replay() -> Test {
    let _host = SELLER_HOST.lock().await;
    let m = |n| WireMoney::new(n, CurrencyCode::RUB);
    let bad = TaxFixture::new(false)?;
    let fp0 = fingerprint(&bad.ctx.org_id, "WB", &["u1", "w1"])?;
    bad.stage("u1", "2026-04-07", 6_100_000, vec![(vec!["u1".into(), "w1".into()], serde_json::from_value(json!({"fingerprint":fp0,"operation":"MP_REWARD_NEGATIVE_COMP","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(6_100_000),"reward":m(-6_100_000)}))?)]).await?;
    let err = bad.cmd(POST, "u1", json!({"filingUnitId":bad.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":false,"rateWeights":{"22/122":m(61_000_000)}}}), "u-post").await.err().ok_or("expected rejection")?;
    assert_eq!(err.code, "aifina.validation.invalid_payload");

    let f = TaxFixture::new(true)?;
    let (fp1, fp2) = (
        fingerprint(&f.ctx.org_id, "WB", &["w1", "rw"])?,
        fingerprint(&f.ctx.org_id, "WB", &["w2", "rw"])?,
    );
    f.stage("wb-w1", "2026-04-07", 6_100_000, vec![(vec!["w1".into(), "rw".into()], serde_json::from_value(json!({"fingerprint":fp1,"operation":"MP_REWARD_NEGATIVE_COMP","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(6_100_000),"reward":m(-6_100_000)}))?)]).await?;
    f.cmd(POST, "wb-w1", json!({"filingUnitId":f.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":false,"rateWeights":{"22/122":m(61_000_000)}}}), "w1-post").await?;
    assert_eq!(f.q_i64("SELECT count(*) FROM mkt_reward_netting_period WHERE org_id=?1 AND comp_gross_minor=6100000 AND comp_vat_minor=1100000 AND comp_net_income_minor=5000000 AND treatment='PROVISIONAL_COMP'")?,1);
    f.stage("wb-w2", "2026-04-30", -9_000_000, vec![(vec!["w2".into(), "rw".into()], serde_json::from_value(json!({"fingerprint":fp2,"operation":"COMMISSION","buyerSegment":"B2C_KVO26","qtyMicro":"0","netForPay":m(-9_000_000),"reward":m(9_000_000)}))?)]).await?;
    let close = || json!({"filingUnitId":f.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":true,"documentRef":"UPD-2026-04","rateWeights":{"22/122":m(61_000_000)}}});
    f.cmd(POST, "wb-w2", close(), "w2-close-1").await?;
    let snap = || {
        Ok::<_, Box<dyn std::error::Error>>((
        f.q_i64("SELECT count(*) FROM fin_journal_entry WHERE org_id=?1 AND book_code='RSBU' AND is_red_storno=1")?,
        f.q_i64("SELECT count(*) FROM tax_event WHERE org_id=?1")?,
        f.q_i64("SELECT SUM(sales_gross_minor) FROM ru_vat_sales_book WHERE org_id=?1")?,
        f.q_i64("SELECT SUM(vat_22_minor) FROM ru_vat_sales_book WHERE org_id=?1")?,
        f.q_i64("SELECT upd_expense_minor FROM mkt_reward_netting_period WHERE org_id=?1 AND upd_period_key='2026-04'")?,
        f.q_i64("SELECT SUM(l.amount_minor) FROM fin_journal_line l JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id JOIN fin_journal_entry e ON e.org_id=l.org_id AND e.id=l.entry_id WHERE l.org_id=?1 AND e.book_code='RSBU' AND v.code='44.01' AND l.side='debit'")?,
    ))
    };
    assert_eq!(snap()?, (1, 2, 0, 0, 2_900_000, 2_900_000));
    f.cmd(POST, "wb-w2", close(), "w2-close-2").await?;
    assert_eq!(snap()?, (1, 2, 0, 0, 2_900_000, 2_900_000));
    for (field, change, status) in [
        ("periodKey", json!("2026-03"), 422),
        ("rateWeights", json!({"10/110":m(61000000)}), 409),
        ("updVatRateCode", json!("10/110"), 409),
        (
            "rateWeights",
            json!({"22/122":WireMoney::new(1,CurrencyCode::USD)}),
            400,
        ),
    ] {
        let mut changed = close();
        changed["wbReward"][field] = change;
        let err = f
            .cmd(POST, "wb-w2", changed, &format!("changed-{field}-{status}"))
            .await
            .err()
            .ok_or("expected rejection")?;
        assert_eq!(
            (err.code.as_str(), err.status),
            ("aifina.validation.invalid_payload", status),
            "{err:?}"
        );
        assert_eq!(snap()?, (1, 2, 0, 0, 2900000, 2900000));
    }
    let Err(err) = f.cmd(POST, "wb-w2", json!({"filingUnitId":f.unit,"wbReward":{"periodKey":"2026-04","nettingPeriod":"MONTHLY_UPD_TRUEUP","isClosingUpd":true,"documentRef":"UPD-2026-04-ALT","rateWeights":{"22/122":m(61_000_000)}}}), "w2-close-3").await else {
        return Err("expected 409 conflict".into());
    };
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.validation.invalid_payload", 409)
    );
    Ok(())
}
