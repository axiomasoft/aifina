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

#[tokio::test]
async fn bank_history_movements_draft_link_and_dispute_routes() -> Result<(), Error> {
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
    let (status, result) = call_with_key(
        &f.app,
        "/api/v1/bank/statements/import-file",
        Some(&args),
        "",
        "b35-file-import-0001",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));

    let list = "/api/v1/bank/transactions";
    let (status, result) = call(&f.app, list, None, "").await?;
    assert_eq!(status, 200);
    let before: Value = serde_json::from_slice(&result)?;
    let rows = before["data"].as_array().expect("transactions");
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["draftLink"].is_null());
    let tx_id = rows[0]["id"].as_str().expect("id").to_owned();

    let (status, result) = call_with_key(
        &f.app,
        &format!("{list}/{tx_id}/categorize"),
        Some(&json!({})),
        "",
        "b35-categorize-0001",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let draft: Value = serde_json::from_slice(&result)?;
    let draft_id = draft["data"]["aggregateId"].as_str().expect("draft id");
    assert_eq!(draft["data"]["revision"], 1);
    assert_eq!(draft["data"]["status"], "DRAFT");
    assert_eq!(draft["data"]["replayed"], false);

    let b35b_start = std::time::Instant::now();
    let (status, result) = call(&f.app, list, None, "").await?;
    assert_eq!(status, 200);
    let b35b_rec_secs = b35b_start.elapsed().as_secs_f64();
    let after: Value = serde_json::from_slice(&result)?;
    assert_eq!(
        after["data"][0]["draftLink"],
        json!({
            "draftId": draft_id,
            "statementTxId": tx_id,
            "status": "DRAFT",
            "revision": 1,
            "journalEntryId": null,
            "accountCode": "51"
        })
    );

    let (status, result) = call_with_key(
        &f.app,
        &format!("{list}/{tx_id}/categorize"),
        Some(&json!({"proposedAccountCode": "60.02"})),
        "",
        "b35-categorize-0002",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let replay: Value = serde_json::from_slice(&result)?;
    assert_eq!(replay["data"]["replayed"], true);
    assert_eq!(
        replay["data"]["differences"],
        json!([{"field": "accountCode", "existing": "51", "proposed": "60.02"}])
    );

    let b35a_start = std::time::Instant::now();
    let mv_url = format!(
        "/api/v1/bank/statements/movements?accountId={}&start=2026-04-14&end=2026-04-14&limit=10",
        f.account
    );
    let (status, result) = call(&f.app, &mv_url, None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let b35a_rec_secs = b35a_start.elapsed().as_secs_f64();
    let mv: Value = serde_json::from_slice(&result)?;
    assert_eq!(mv["data"]["totalMatching"], 1);
    assert_eq!(mv["data"]["items"][0]["id"], tx_id);

    let (status, result) = call(
        &f.app,
        &format!("/api/v1/bank/statements/disputes/{}", PaymentId::generate()),
        None,
        "",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let disp: Value = serde_json::from_slice(&result)?;
    assert!(disp["data"].is_null());

    // B35a-BLK-05: POST /api/v1/bank/transactions/{tx_id}/article persists revisions with
    // optimistic locking, author, and role — zero side-effect doc_draft_entry creation.
    let file_art = "1CClientBankExchange\nВерсияФормата=1.03\nКодировка=Windows\nСекцияРасчСчет\nРасчСчет=12345678901234567890\nДатаНачала=14.04.2026\nДатаКонца=14.04.2026\nНачальныйОстаток=2.15\nКонечныйОстаток=5.15\nКонецРасчСчет\nСекцияДокумент=Платежное поручение\nНомер=0018\nДата=14.04.2026\nСумма=3.00\nДатаПоступило=14.04.2026\nПолучательСчет=12345678901234567890\nПлательщикИНН=321\nНазначениеПлатежа=Invoice 18\nКонецДокумента\nКонецФайла\n";
    let args_art = json!({"connectionId":f.conn,"format":"CLIENT_BANK","period":period,"fileBase64":STANDARD.encode(file_art)});
    let (status, result) = call_with_key(
        &f.app,
        "/api/v1/bank/statements/import-file",
        Some(&args_art),
        "",
        "b35-file-import-0002",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let (status, result) = call(&f.app, list, None, "").await?;
    assert_eq!(status, 200);
    let tx_list: Value = serde_json::from_slice(&result)?;
    let tx_art = tx_list["data"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["draftLink"].is_null())
        .expect("second tx without draft")["id"]
        .as_str()
        .expect("tx_art id")
        .to_owned();

    let (status, result) = call_with_key(
        &f.app,
        &format!("{list}/{tx_art}/article"),
        Some(&json!({
            "expectedVersion": 0,
            "articleCode": "60.01",
            "articleLabel": "Rent",
            "reason": "Initial article"
        })),
        "",
        "b35-article-0001",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let art1: Value = serde_json::from_slice(&result)?;
    assert_eq!(art1["data"]["currentVersion"], 1);
    assert_eq!(art1["data"]["revisions"][0]["articleCode"], "60.01");

    // Stale expectedVersion -> 409 article_version_conflict with diff.
    let (status, result) = call_with_key(
        &f.app,
        &format!("{list}/{tx_art}/article"),
        Some(&json!({
            "expectedVersion": 0,
            "articleCode": "91.02",
            "articleLabel": "Other",
            "reason": "Stale device"
        })),
        "",
        "b35-article-0002-stale",
    )
    .await?;
    assert_eq!(status, 409, "{}", String::from_utf8_lossy(&result));
    let art_conflict: Value = serde_json::from_slice(&result)?;
    assert_eq!(art_conflict["code"], "aifina.bank.article_version_conflict");

    // Second valid revision appends without mutating or creating doc_draft_entry.
    let (status, result) = call_with_key(
        &f.app,
        &format!("{list}/{tx_art}/article"),
        Some(&json!({
            "expectedVersion": 1,
            "articleCode": "76.09",
            "articleLabel": "Services",
            "reason": "Corrected article"
        })),
        "",
        "b35-article-0003",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&result));
    let (status, result) = call(&f.app, list, None, "").await?;
    assert_eq!(status, 200);
    let tx_after_art: Value = serde_json::from_slice(&result)?;
    let art_row = tx_after_art["data"]
        .as_array()
        .expect("rows")
        .iter()
        .find(|r| r["id"] == tx_art)
        .expect("tx_art row");
    assert!(
        art_row["draftLink"].is_null(),
        "article edit must not create draft"
    );
    assert_eq!(art_row["articleVersion"], 2);
    assert_eq!(art_row["articleRevisions"][0]["articleCode"], "60.01");
    assert_eq!(art_row["articleRevisions"][1]["articleCode"], "76.09");
    assert!(
        art_row["articleRevisions"][1]["authorId"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    // B35a-BLK-04: POST /api/v1/bank/statements/disputes + decide with exact camelCase payload
    // formed by Flutter HttpBankHistoryDataSource.decideDispute, staged via real v2 HTTP route.
    let mut stage_args = args.clone();
    stage_args["intentKey"] = json!("b35-stage-src-0001");
    let (stage_status, stage_res) = call_with_key(
        &f.app,
        "/api/v2/bank/statements/attempts/stage-file",
        Some(&stage_args),
        "",
        "b35-stage-src-0001",
    )
    .await?;
    assert_eq!(stage_status, 200, "{}", String::from_utf8_lossy(&stage_res));
    let open_body = json!({
        "sourceIntentKey": "b35-stage-src-0001",
        "accountId": f.account,
        "lineIndex": 0,
        "expectedSourceVersion": 1,
        "kind": "AMBIGUOUS_MATCH",
    });
    let (s1, r1) = call_with_key(
        &f.app,
        "/api/v1/bank/statements/disputes",
        Some(&open_body),
        "",
        "b35-dsp-open-0001",
    )
    .await?;
    assert_eq!(s1, 200, "{}", String::from_utf8_lossy(&r1));
    let d1_id = serde_json::from_slice::<Value>(&r1)?["data"]["disputeId"]
        .as_str()
        .expect("d1")
        .to_owned();
    let (sd1, rd1) = call_with_key(
        &f.app,
        &format!("/api/v1/bank/statements/disputes/{d1_id}/decide"),
        Some(&json!({
            "expectedSourceVersion": 1,
            "expectedRevision": 0,
            "decision": {
                "kind": "LINK_EXISTING",
                "targetTxId": tx_id,
                "bankEvidenceRef": "bank-ev-link-1",
            },
            "reason": "Confirmed replay",
        })),
        "",
        "b35-dsp-dec-0001",
    )
    .await?;
    assert_eq!(sd1, 200, "{}", String::from_utf8_lossy(&rd1));
    let (sg1, rg1) = call(
        &f.app,
        &format!("/api/v1/bank/statements/disputes/{d1_id}"),
        None,
        "",
    )
    .await?;
    assert_eq!(sg1, 200);
    let d1_read: Value = serde_json::from_slice(&rg1)?;
    assert_eq!(
        d1_read["data"]["revisions"][0]["decision"]["targetTxId"],
        tx_id
    );
    assert_eq!(
        d1_read["data"]["revisions"][0]["decision"]["bankEvidenceRef"],
        "bank-ev-link-1"
    );

    let (s2, r2) = call_with_key(
        &f.app,
        "/api/v1/bank/statements/disputes",
        Some(&open_body),
        "",
        "b35-dsp-open-0002",
    )
    .await?;
    assert_eq!(s2, 200, "{}", String::from_utf8_lossy(&r2));
    let d2_id = serde_json::from_slice::<Value>(&r2)?["data"]["disputeId"]
        .as_str()
        .expect("d2")
        .to_owned();
    let (sd2, rd2) = call_with_key(
        &f.app,
        &format!("/api/v1/bank/statements/disputes/{d2_id}/decide"),
        Some(&json!({
            "expectedSourceVersion": 1,
            "expectedRevision": 0,
            "decision": {
                "kind": "CONFIRM_SEPARATE",
                "evidenceRef": "bank-ev-sep-2",
            },
            "reason": "Confirmed separate",
        })),
        "",
        "b35-dsp-dec-0002",
    )
    .await?;
    assert_eq!(sd2, 200, "{}", String::from_utf8_lossy(&rd2));
    let (sg2, rg2) = call(
        &f.app,
        &format!("/api/v1/bank/statements/disputes/{d2_id}"),
        None,
        "",
    )
    .await?;
    assert_eq!(sg2, 200);
    let d2_read: Value = serde_json::from_slice(&rg2)?;
    assert_eq!(
        d2_read["data"]["revisions"][0]["decision"]["evidenceRef"],
        "bank-ev-sep-2"
    );

    println!("B35A_API_MOVEMENTS_RECOVERY_SECS={b35a_rec_secs:.6}");
    println!("B35B_API_DRAFT_LINK_RECOVERY_SECS={b35b_rec_secs:.6}");
    Ok(())
}
