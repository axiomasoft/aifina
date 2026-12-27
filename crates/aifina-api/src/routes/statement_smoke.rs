use super::*;
use base64::engine::general_purpose::STANDARD;

#[tokio::test]
async fn statement_smoke_sandbox_merge_query_draft_and_close() -> Result<(), Error> {
    let f = setup().await?;
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    install_journal_tables(db)?;
    let gl = aifina_core::AccountId::generate();
    db.execute(
        "UPDATE core_organization SET settings=?1 WHERE id=?2",
        [
            &json!({"bankLedgerAccounts":{f.account.as_str():gl}}).to_string(),
            f.org.as_str(),
        ],
    )?;
    db.execute(
        "INSERT INTO ref_currency VALUES(?1,'RUB','643',2,'HALF_EVEN','HALF_EVEN',1)",
        [PaymentId::generate().as_str()],
    )?;
    db.execute("INSERT INTO fin_account(id,org_id,created_at,code,kind,currency,opened_on) VALUES(?1,?2,1,'51','active','RUB','2026-01-01')",[gl.as_str(),f.org.as_str()])?;
    db.execute("INSERT INTO bnk_cat_rule(id,org_id,rule_code,priority,predicate_jcs,account_code) VALUES(?1,?2,'receipt',60,'{\"counterpartyInn\":\"321\"}','51')",[PaymentId::generate().as_str(),f.org.as_str()])?;
    tx.commit()?;
    let file = "1CClientBankExchange\nВерсияФормата=1.03\nКодировка=Windows\nСекцияРасчСчет\nРасчСчет=12345678901234567890\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nНачальныйОстаток=0.00\nКонечныйОстаток=2.15\nКонецРасчСчет\nСекцияДокумент=Платежное поручение\nНомер=0017\nДата=14.04.2026\nСумма=2.15\nДатаПоступило=14.04.2026\nПолучательСчет=12345678901234567890\nПлательщикИНН=321\nНазначениеПлатежа=Invoice 17\nКонецДокумента\nКонецФайла\n";
    let period = json!({"start":"2026-04-14","end":"2026-04-14"});
    let args = json!({"connectionId":f.conn,"format":"CLIENT_BANK","period":period,"fileBase64":STANDARD.encode(file)});
    let list = "/api/v1/bank/transactions";
    let mut identities = Vec::new();
    for key in ["file-import-00001", "file-import-00002"] {
        let (status, result) = call_with_key(
            &f.app,
            "/api/v1/bank/statements/import-file",
            Some(&args),
            "",
            key,
        )
        .await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
        let (status, result) = call(&f.app, list, None, "").await?;
        assert_eq!(status, 200);
        let v: Value = serde_json::from_slice(&result)?;
        let rows = v["data"].as_array().expect("transactions");
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["entry"]["amount"],
            json!({"minor":"215","currency":"RUB"})
        );
        assert!(rows[0]["draftLink"].is_null(), "no draft before categorize");
        identities.push(rows[0]["id"].as_str().expect("id").to_owned());
    }
    assert_eq!(identities[0], identities[1]);
    let (status, result) = call_with_key(
        &f.app,
        &format!("/api/v1/bank/connections/{}/sync", f.conn),
        Some(&json!({"account20":"12345678901234567890","period":period})),
        "",
        "sync-request-0001",
    )
    .await?;
    assert_eq!(status, 202, "{}", String::from_utf8_lossy(&result));
    wait_for(
        &f.host,
        "SELECT count(*) FROM bnk_sync_job WHERE state='DONE'",
    )
    .await?;
    let (status, result) = call_with_key(
        &f.app,
        &format!("{list}/{}/categorize", identities[0]),
        Some(&json!({})),
        "",
        "categorize-request-001",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let draft: Value = serde_json::from_slice(&result)?;
    let fields = &draft["data"]["draft"];
    assert_eq!(
        fields["sourceEntry"]["amount"],
        json!({"currency":"RUB","minor":"215"})
    );
    assert_eq!(fields["sourceEntry"]["externalEntryId"], "posted-17");
    assert_eq!(fields["statementTxId"], identities[0]);
    assert_eq!(fields["accountCode"], "51");
    let draft_id = draft["data"]["aggregateId"]
        .as_str()
        .expect("draft id")
        .to_owned();
    let rec_start = std::time::Instant::now();
    let (status, result) = call(&f.app, list, None, "").await?;
    assert_eq!(status, 200);
    let rec_secs = rec_start.elapsed().as_secs_f64();
    let after_list: Value = serde_json::from_slice(&result)?;
    assert_eq!(
        after_list["data"][0]["draftLink"],
        json!({
            "draftId": draft_id,
            "statementTxId": identities[0],
            "status": "DRAFT",
            "revision": 1,
            "journalEntryId": null,
            "accountCode": "51"
        })
    );
    let (status, result) = call_with_key(
        &f.app,
        &format!("{list}/{}/categorize", identities[0]),
        Some(&json!({"proposedAccountCode": "60.02"})),
        "",
        "categorize-request-002",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let replay_diff: Value = serde_json::from_slice(&result)?;
    assert_eq!(replay_diff["data"]["replayed"], true);
    assert_eq!(replay_diff["data"]["revision"], 1);
    assert_eq!(
        replay_diff["data"]["differences"],
        json!([{"field": "accountCode", "existing": "51", "proposed": "60.02"}])
    );
    println!("B35D_API_DRAFT_LINK_RECOVERY_SECS={rec_secs:.6}");
    assert!(rec_secs >= 0.0, "recovery_secs={rec_secs:.6}");
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r
            .get::<_, i64>(0))?,
        1
    );
    assert_eq!(db.query_row("SELECT count(*) FROM doc_draft_entry WHERE status='DRAFT' AND journal_entry_id IS NULL",[],|r|r.get::<_,i64>(0))?,1);
    assert_eq!(
        db.query_row("SELECT count(*) FROM fin_journal_entry", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT variance_minor FROM bnk_daily_balance WHERE movement_variance_minor=0",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        215
    );
    let mut owner = f.local.1.get().expect("query context").clone();
    owner.active_role_id = "standalone_owner".into();
    let err = aifina_store_sqlite::adapters::metadata::dispatch(
        db,
        &owner,
        "ledger.period.hard_close",
        &json!({"bookCode":"RSBU","periodDate":"2026-04-30","expectedEpoch":1,"reason":"year end"}),
        "close-request-0001",
        1,
        false,
    )
    .expect_err("unreconciled bank");
    assert_eq!(
        err.code, "aifina.ledger.period_close_blocked_by_bank_gap",
        "{}",
        err.detail
    );
    Ok(())
}
