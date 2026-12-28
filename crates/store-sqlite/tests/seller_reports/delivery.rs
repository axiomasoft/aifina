use super::super::gateway::page;
use super::*;
use crate::engines::marketplaces::Profile;
pub(super) fn rejected<T>(r: Result<T>, status: u16) -> Test {
    let e = r.err().ok_or("unexpected success")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (status, "aifina.validation.invalid_payload"),
        "{e:?}"
    );
    Ok(())
}

pub(super) fn statement(f: &Fixture, entry: &str, minor: i64, payer: &str) -> Test<PrefixedUlid> {
    let db = f.writer.0.lock().map_err(invalid)?;
    let org = f.ctx.org_id.as_str();
    let row = PrefixedUlid::generate("bnk")?;
    db.execute_batch(&format!("INSERT OR IGNORE INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES('{org}','bnk_01J00000000000000000000001','bank','vault:bank');
        INSERT OR IGNORE INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES('{org}','acc_01J00000000000000000000001','bnk_01J00000000000000000000001','00000000000000000000','000000000','RUB');
        INSERT OR IGNORE INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES('{org}','imp_01J00000000000000000000001','acc_01J00000000000000000000001','{}','{DAY}','{DAY}')","a".repeat(64)))?;
    db.execute("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,journal_entry_id,counterparty_name,counterparty_inn,purpose)
        VALUES(?1,?2,'acc_01J00000000000000000000001','imp_01J00000000000000000000001',?3,?4,'RUB',1,0,?5,0,?2,'POSTED_SETTLED',?6,'Seller',?7,'Payout')",params![org,row.as_str(),DAY,minor,jcs_sha256_hex(&row)?,entry,payer])?;
    Ok(row)
}

#[tokio::test]
async fn transferred_saturday_and_two_settled_credits() -> Test {
    let f = Fixture::new()?;
    f.stage(10000, 10000, "pending", true, false).await?;
    let basis = f.journal(false)?;
    f.write(POST, json!({"journalEntryId":basis})).await?;
    f.writer.0.lock().map_err(invalid)?.execute(
        "UPDATE mkt_seller_account SET calendar_jcs=?1",
        [r#"{"2026-03-07":true,"2026-03-09":false,"2026-03-12":false}"#],
    )?;
    let entry = f.journal_amount(true, 4000)?;
    let link = async |id: PrefixedUlid| f.write(PAYOUT, json!({"bankStatementRowId":id})).await;
    for (amt, payer, status) in [(4000, "other", 400), (4001, "12345", 422)] {
        rejected(link(statement(&f, &entry, amt, payer)?).await, status)?;
    }
    for (change, status) in [
        ("currency_code='USD'", 400),
        ("is_credit=FALSE", 400),
        ("booking_date='2026-03-07'", 422),
        ("journal_entry_id=NULL,status='PENDING_HOLD'", 400),
        ("journal_entry_id=NULL,status='EXPIRED_HOLD'", 400),
    ] {
        let id = statement(&f, &entry, 4000, "12345")?;
        f.writer.0.lock().map_err(invalid)?.execute(
            &format!("UPDATE bnk_statement_tx SET {change} WHERE id=?1"),
            [id.as_str()],
        )?;
        rejected(link(id).await, status)?;
    }
    let first = statement(&f, &entry, 4000, "12345")?;
    for _ in 0..2 {
        assert_eq!(
            link(first.clone()).await?["payout"]["settled"]["minor"],
            "4000"
        );
    }
    let transit = "PARTIAL_PAYOUT_IN_TRANSIT";
    let alert = "DISCREPANCY_ALERT";
    for (day, status) in [
        (7, transit),
        (9, transit),
        (15, transit),
        (16, transit),
        (17, alert),
    ] {
        let at = format!("2026-03-{day:02}T00:00:00Z").parse::<jiff::Timestamp>()?;
        for _ in 0..2 {
            f.writer.with(|db| {
                let tx = db.transaction().map_err(invalid)?;
                let mut payload = f.filter();
                payload["checkOnly"] = json!(true);
                let mut ctx = f.ctx.clone();
                ctx.correlation_id = CommandReceiptId::generate();
                tax::command(
                    &tx,
                    &ctx,
                    PAYOUT,
                    &payload,
                    ctx.correlation_id.as_str(),
                    at.as_millisecond(),
                )?;
                tx.commit().map_err(invalid)
            })?;
        }
        let data = f
            .writer
            .with(|db| tax::query(db, &f.ctx, GET, &f.filter(), at.as_millisecond()))?
            .data;
        assert_eq!(data["payout"]["status"], status, "{day}");
        assert_eq!(
            data["notifications"].as_array().ok_or("inbox")?.len(),
            usize::from(day == 17)
        );
        assert_eq!(
            data["payout"]["residual"],
            json!({"currency":"RUB","minor":"6000"})
        );
    }
    rejected(link(statement(&f, &entry, 4000, "12345")?).await, 409)?;
    for (amt, status, minor) in [(6000, "MATCHED_ZERO_DELTA", "0"), (1, alert, "-1")] {
        let id = f.journal_amount(true, amt)?;
        let result = link(statement(&f, &id, amt, "12345")?).await?;
        assert_eq!(result["payout"]["status"], status);
        assert_eq!(result["payout"]["residual"]["minor"], minor);
    }
    let view = f.get().await?;
    let inbox = view["notifications"].as_array().ok_or("inbox")?;
    assert_eq!(inbox.len(), 2);
    assert_eq!(inbox[0]["reason"], "OVERDUE");
    assert_eq!(inbox[1]["residual"]["minor"], "-1");
    Ok(())
}

#[tokio::test]
async fn retained_workbooks_and_api_pages() -> Test {
    let ym = Profile::Ym("7".into(), "9".into(), "goods-realization".into());
    for (profile, tag, n) in [
        (Profile::Wb, "WB", 1),
        (Profile::Ozon, "OZ", 500),
        (ym, "YM", 1),
    ] {
        let f = Fixture::new()?;
        let db = || f.writer.0.lock().map_err(invalid);
        db()?.execute("UPDATE mkt_seller_account SET profile=?1", [tag])?;
        page(
            &f.writer,
            &f.ctx,
            &f.cas,
            &f.key,
            (profile, f.cab.clone(), f.doc.clone(), DAY, n),
            None,
        )
        .await?;
        let filter = json!({"cabinetId":f.cab,"externalReportId":"73"});
        let data = f
            .writer
            .with(|db| tax::query(db, &f.ctx, GET, &filter, NOW))?
            .data;
        assert_eq!(data["complete"], true);
        assert_eq!(data["lines"].as_array().ok_or("lines")?.len(), n);
        assert_eq!(
            data["reconciliationDelta"],
            json!(WireMoney::new(0, CurrencyCode::RUB))
        );
    }
    Ok(())
}
