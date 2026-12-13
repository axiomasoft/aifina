use super::*;
use aifina_client_bridge::api::*;
use aifina_store_pg::migration::table_io_sqlite::fetch_sqlite_row_by_pk;
use encrypted_connection::with_encrypted_conn;
use local_host::envelope;
use rusqlite::Connection;

fn doc(n: u64) -> DocumentId {
    DocumentId::from_parts(5, 0, n)
}
const SELLER: &str = fixtures::SELLER_PARTY;

fn evidence(n: u64, date: &str) -> Value {
    json!({"channel":"CARD","operation":"SALE","timestampMs":1775808000000_i64,"terminal":"T","rrn":format!("000{n}"),"operationDate":date})
}
fn sale(n: u64, day: &str, gross: i64, net: i64) -> Value {
    let mut r = receipt(n, day, gross, net, "");
    r["evidenceV2"] = evidence(n, day);
    r
}
fn fee(n: u64, unit: &str) -> Value {
    json!({"sourceDocId":doc(n),"filingUnitId":unit})
}
fn claim(unit: &str, ids: Value, key: &str) -> Call {
    Call::new(
        "ru.vat.purchase_book.claim",
        key,
        json!({
            "filingUnitId":unit,"newInvoice":{"sourceDocId":doc(7),"invoiceKind":"SHIPMENT_UPD1","number":"BANK-4","sellerPartyId":SELLER,"noPartialSplit":false},
            "acquiringBatchIds":ids,"originKind":"STANDARD_PURCHASE","titleTransferDate":"2026-04-30","physicalReceiptDate":"2026-04-30",
            "sfReceivedAtMs":1777593600000_i64,"orgTzOffsetMinutes":0,"targetVatPeriod":"2026-Q2","targetSheetKind":"main",
            "claimDate":"2026-04-30","claimVat":money(112200),"kvoCode":"01"
        }),
    )
}

fn inspect(db: &Connection, org: &OrgId) -> Test {
    let count = |sql: &str| db.query_row(sql, [], |r| r.get::<_, i64>(0));
    assert_eq!(count("PRAGMA foreign_keys")?, 1);
    assert_eq!(count("SELECT count(*) FROM pragma_foreign_key_check")?, 0);
    let pos = |name: &str| {
        MIGRATION_TABLE_DAG
            .iter()
            .position(|t| *t == name)
            .ok_or("missing dependency")
    };
    for name in TABLES {
        assert_eq!(
            MIGRATION_TABLE_DAG.iter().filter(|t| **t == name).count(),
            1
        );
        assert_eq!(
            count(&format!(
                "SELECT strict FROM pragma_table_list WHERE name='{name}'"
            ))?,
            1
        );
        let mut keys = db.prepare("SELECT DISTINCT \"table\" FROM pragma_foreign_key_list(?1)")?;
        for parent in keys.query_map([name], |r| r.get::<_, String>(0))? {
            assert!(pos(&parent?)? < pos(name)?);
        }
        let id: String =
            db.query_row(&format!("SELECT id FROM {name} LIMIT 1"), [], |r| r.get(0))?;
        let row = fetch_sqlite_row_by_pk(db, org.as_str(), name, &json!({"id":id}))?
            .ok_or("missing portable row")?;
        assert_eq!(
            row.as_object().ok_or("row")?.len(),
            usize::try_from(count(&format!(
                "SELECT count(*) FROM pragma_table_info('{name}')"
            ))?)?
        );
    }
    for (sql, code) in [(BAD_VAT, 275), (BAD_SLIP, 275), (BAD_FK, 787)] {
        let err = db.execute(sql, []).err().ok_or("constraint accepted")?;
        assert_eq!(err.sqlite_error().map(|e| e.extended_code), Some(code));
    }
    assert_eq!(
        count("SELECT count(DISTINCT fee_upd_invoice_id) FROM bnk_acquiring_batch")?,
        1
    );
    assert_eq!(
        count("SELECT count(*) FROM bnk_acquiring_batch WHERE fee_upd_invoice_id IS NOT NULL")?,
        2
    );
    assert_eq!(
        count(
            "SELECT count(*) FROM ru_vat_purchase_book WHERE kvo_code='01' AND deductible_vat_minor=112200"
        )?,
        1
    );
    let clearing=count("SELECT SUM(p.base_amount_minor) FROM bnk_acquiring_batch b
        JOIN fin_journal_corr_pair p ON p.org_id=b.org_id AND p.entry_id IN (b.journal_entry_id,b.fee_entry_id)
        JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
        WHERE c.code='57.03' AND p.book_code='RSBU' AND b.gross_minor>=8000000")?;
    let income = count(
        "SELECT SUM(gross_minor) FROM bnk_acquiring_batch WHERE gross_minor>=8000000 AND status='RECONCILED'",
    )?;
    let paid = count(
        "SELECT SUM(net_minor) FROM bnk_acquiring_batch WHERE gross_minor>=8000000 AND status='RECONCILED'",
    )?;
    assert_eq!(
        (income, paid, 38_000_000 - clearing),
        (38_000_000, 37_358_000, 0)
    );
    let mut stmt = db.prepare(
        "SELECT j.occurred_on,d.code,c.code,sum(p.base_amount_minor) FROM fin_journal_corr_pair p
        JOIN fin_journal_entry j ON j.org_id=p.org_id AND j.id=p.entry_id
        JOIN fin_entry_seal e ON e.org_id=p.org_id AND e.entry_id=p.entry_id
        JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
        JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
        WHERE p.book_code='RSBU' GROUP BY j.occurred_on,d.code,c.code",
    )?;
    let actual = stmt
        .query_map([], |r| {
            Ok((
                (
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ),
                r.get::<_, i64>(3)?,
            ))
        })?
        .collect::<Result<std::collections::BTreeMap<_, _>, _>>()?;
    for (day, dr, cr, n) in [
        ("2026-04-10", "19.04", "76.09", 44000),
        ("2026-04-11", "19.04", "76.09", 44000),
        ("2026-04-12", "19.04", "76.09", 22000),
        ("2026-04-10", "91.02", "76.09", 200000),
        ("2026-04-13", "51", "57.03", 37533600),
        ("2026-04-13", "76.09", "57.03", 622300),
        ("2026-04-13", "91.02", "57.03", 32000),
        ("2026-04-30", "68.02", "19.04", 112200),
    ] {
        assert_eq!(actual[&(day.into(), dr.into(), cr.into())], n);
    }
    Ok(())
}

#[tokio::test]
async fn weekend_accruals_one_bank_invoice_and_encrypted_restart() -> Test {
    let (root, dir, seal, org, init) = local_host::initialize().await?;
    shutdown_graceful(&init.core, 5000).await?;
    drop(init);
    let path = root.path().join("store");
    let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
    let seed = seed(&org)?;
    with_encrypted_conn(&path, |db| {
        let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
        tx.execute("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,1,'Bank','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",[org.as_str()]).map_err(|e|e.to_string())?;
        tx.execute_batch(&fixtures::seed_ru_vat_sql(&org, &release, false)?)
            .map_err(|e| e.to_string())?;
        tx.execute_batch(&seed).map_err(|e| e.to_string())?;
        for (n, day, base, vat) in [
            (1, 10, 200000, 44000),
            (2, 11, 200000, 44000),
            (3, 12, 100000, 22000),
            (4, 13, 10000, 2200),
            (7, 30, 510000, 112200),
            (8, 30, 510000, 112200),
        ] {
            tx.execute_batch(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id) VALUES('{}','{org}',1,'vat_purchase_22','ACQ-{n}',1,'2026-04-{day}','POSTED','RUB',{base},{vat},'manual','{{}}',1,'operator',1,'{SELLER}');",doc(n))).map_err(|e|e.to_string())?;
        }
        tx.commit().map_err(|e| e.to_string())
    })?;
    let reopen = async || {
        open_local_core(
            dir.clone(),
            org.to_string(),
            "in_memory_empty_test".into(),
            KeystoreUnlockCredential::master_password(PASSWORD.into(), false),
            seal.clone(),
        )
        .await
    };
    let core = reopen().await?;
    let write = async |c: Call| -> Test<String> {
        let key = c.idempotency.clone();
        Ok(dispatch_command(&core, envelope(&org, c)?)
            .await
            .map_err(|e| format!("{key} {e}"))?
            .aggregate_id)
    };
    let query = callbacks!(query, core);
    let view =
        async |id: &str| -> Result<Value, String> { query(VIEW, json!({"batchId":id})).await };
    write(Call::new("tax.install_pack", "install", release.request)).await?;
    let unit=write(Call::new("tax.provision_filing_unit","unit",json!({"packCode":"pack.ru.vat.2026","preset":"ru_osno_vat_22","period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}))).await?;
    let mut file = String::new();
    let mut receipts = Vec::new();
    let mut docs = json!({});
    for (n, day, amount) in [
        (1, "2026-04-10", 244000),
        (2, "2026-04-11", 244000),
        (3, "2026-04-12", 122000),
    ] {
        let id = format!("card{n}");
        file.push_str(&row(&id, "", 10000000, amount, false, &evidence(n, day))?);
        docs[id] = fee(n, &unit);
        receipts.push(sale(n, day, 10000000, 10000000 - amount));
    }
    let provisional = write(Call::new(
        RECONCILE,
        "shifts",
        json!({"accountId":ACCOUNT,"settlementTxId":statement(1),"receipts":receipts}),
    ))
    .await?;
    assert_eq!(
        view(&provisional).await?["status"],
        "SUBSET_SUM_PROVISIONAL"
    );
    let card=write(Call::new(RECONCILE,"card",json!({"accountId":ACCOUNT,"settlementTxId":statement(1),"file":registry(&file),"feeDocuments":docs}))).await?;
    assert_eq!(card, provisional);
    let sbp = write(transfer()?).await?;
    for (id, gross, net, commission, vat) in [
        (&card, 30000000, 29390000, 610000, 110000),
        (&sbp, 8000000, 7968000, 32000, 0),
    ] {
        let v = view(id).await?;
        assert_eq!(v["status"], "RECONCILED");
        for (field, expected) in [
            ("grossIncome", gross),
            ("payout", net),
            ("fee", commission),
            ("feeVat", vat),
        ] {
            assert_eq!(v[field], money(expected));
        }
    }
    let extra=write(Call::new(RECONCILE,"extra",json!({"accountId":ACCOUNT,"settlementTxId":statement(3),"receipts":[sale(4,"2026-04-13",100000,87800)],"file":registry(&row("extra","",100000,12200,false,&evidence(4,"2026-04-13"))?),"feeDocuments":{"extra":fee(4,&unit)}}))).await?;
    let ids = json!([card, extra]);
    let reject = async |c: Call| -> Test {
        let error = dispatch_command(&core, envelope(&org, c)?)
            .await
            .err()
            .ok_or("claim accepted")?;
        assert_eq!(
            (error.status, error.code.as_str()),
            (422, "aifina.bank.invalid_acquiring_fee"),
            "{error}"
        );
        Ok(())
    };
    reject(claim(&unit, json!([card]), "mismatch")).await?;
    reject(claim(&unit, json!([]), "empty")).await?;
    write(claim(&unit, ids, "invoice")).await?;
    let mut reused = claim(&unit, json!([card, extra]), "reused");
    reused.body["newInvoice"]["number"] = json!("BANK-5");
    reused.body["newInvoice"]["sourceDocId"] = json!(doc(8));
    reject(reused).await?;
    let mut refund = sale(5, "2026-04-13", 100, 100);
    refund["evidenceV2"]["operation"] = json!("REFUND");
    let file = registry(&row("refund", "", 100, 0, false, &refund["evidenceV2"])?);
    let debt = write(Call::new(
        RECONCILE,
        "refund",
        json!({"accountId":ACCOUNT,"receipts":[refund],"file":file}),
    ))
    .await?;
    let v = view(&debt).await?;
    assert_eq!(v["carryOut"], money(-100));
    assert_eq!(v["payout"], money(0));
    assert_eq!(v["settlementTxId"], Value::Null);
    let file = registry(&row(
        "later",
        "",
        87900,
        0,
        false,
        &evidence(6, "2026-04-13"),
    )?);
    let next=write(Call::new(RECONCILE,"later",json!({"accountId":ACCOUNT,"settlementTxId":statement(4),"carryFromId":debt,"adjustments":{"carryIn":money(-100)},"file":file,"receipts":[sale(6,"2026-04-13",87900,87900)]}))).await?;
    assert_eq!(view(&next).await?["payout"], money(87800));
    shutdown_graceful(&core, 5000).await?;
    drop(core);
    with_encrypted_conn(&path, |db| inspect(db, &org).map_err(|e| e.to_string()))?;
    let core = reopen().await?;
    let r = dispatch_command(&core, envelope(&org, transfer()?)?).await?;
    assert!(r.idempotency_replayed);
    assert_eq!(r.aggregate_id, sbp);
    shutdown_graceful(&core, 5000).await?;
    Ok(())
}
