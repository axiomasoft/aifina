use super::*;
use aifina_pack_ru_pack_builder::release_candidate::{prepare_catering_region, prepare_release};
use aifina_store_sqlite::engines::bank::acquiring::RECONCILE;
use seed::{ACCOUNT, receipt, statement};
use std::io::{Cursor, Write};
pub(super) const PATH: &str = "/api/v1/seams/catering/shifts";
const FEE: &str = "doc_00000000000000000000000500";

pub(super) async fn install(h: &Host) -> Test {
    let mut release = fixtures::build_ru_vat_release(h.now)?;
    let base = release.digest.clone();
    let sql = fixtures::seed_ru_vat_sql(&context()?.org_id, &release, h.server.is_some())?;
    h.fixture(
        sql.split_once("INSERT INTO fin_account(")
            .ok_or("VAT parents")?
            .0,
    )
    .await?;
    h.send(
        "tax.install_pack",
        "restaurant-base",
        release.request.clone(),
    )
    .await?;
    release
        .request
        .as_object_mut()
        .ok_or("request")?
        .remove("module");

    let (manifest, _) = prepare_release(&release.version, vec![])?.parse()?;
    let overlay = prepare_catering_region(
        &manifest,
        "RU-30",
        2025,
        aifina_core::Money::new(6000000, aifina_core::CurrencyCode::RUB)?,
        "fixture",
    )?;
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in overlay
        .files
        .into_iter()
        .chain([("manifest.jcs.json".into(), overlay.manifest)])
    {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(&data)?;
    }
    release.request["archive"] = json!(STANDARD.encode(zip.finish()?.into_inner()));
    release.request["target"] = json!("packs/ru/catering.atcp");
    aifina_testkit::finbridge::release::configure(&mut release, "HALF_UP", 2)?;
    h.fixture(&format!("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind)
    SELECT 'pkg_00000000000000000000000022',created_at,'{}',channel,scope,content_schema_version,signature_meta,'{}','regional_overlay' FROM regc_package WHERE manifest_hash='{base}'",release.version,release.digest)).await?;
    h.send("tax.install_pack", "restaurant-region", release.request)
        .await?;
    let mut data =
        include_str!("../../../aifina-store-sqlite/src/adapters/catering/fixtures/year.sql")
            .replace("WAGE", "6000000")
            .replace("pack_code='base'", &format!("content_sha256='{base}'"))
            .replace(
                "('57.03'),",
                "('90.02.1'),('M.COGS'),('M.INV'),('60.неотф'),('M.AP'),('62.02'),('62.Р'),",
            )
            .replace(
                "\"fnNumber\":\"002\"",
                &format!("\"fnNumber\":\"002\",\"bankAccountId\":\"{ACCOUNT}\""),
            )
            .replace("content_sha256,0\n", "content_sha256,FALSE\n")
            .replace("'balance',kind,1,", "'balance',kind,TRUE,")
            .replace("'{}',1,1,0 FROM", "'{}',1,1,FALSE FROM");
    if h.server.is_some() {
        data = data.replace("'{}',1,1,FALSE FROM", "'{}'::jsonb,1,1,FALSE FROM");
        data = data.replace(
            "printf('%026d',row_number() OVER (ORDER BY book,code))",
            "lpad(CAST(row_number() OVER (ORDER BY book,code) AS TEXT),26,'0')",
        );
    }
    h.fixture(&data).await?;
    h.count(&format!("tax_pack_install WHERE status='ACTIVE' AND content_sha256 IN ('{base}','{}') AND length(trust_state_jcs)>2",release.digest),2).await
}

const QRC: &str = "00000000000000000000000000000001";
fn card() -> Value {
    let mut v = shift();
    v["salesCateringOwnMinor"] = json!("28150000");
    v["tenders"]["cardAcquiringMinor"] = json!("20000000");
    v["tenders"]["sbpMinor"] = json!("8000000");
    v["slips"] = json!([
        {"kind":"CARD","terminalId":"01","rrn":"0001","grossMinor":"20000000","receiptUlid":"ext_00000000000000000000000101"},
        {"kind":"SBP","qrcId":QRC,"grossMinor":"8000000","receiptUlid":"ext_00000000000000000000000102"}
    ]);
    v["economicDate"] = json!("2026-04-12");
    v["openedAt"] = json!("2026-04-12T06:00:00Z");
    v["closedAt"] = json!("2026-04-12T21:00:00Z");
    v
}
pub(super) async fn fiscal(h: &Host, app: &Router, match_bank: bool) -> Test<Value> {
    let source = custody(&*h.vault, &ORG.parse()?, card()).await?;
    h.request(
        app,
        PATH,
        &source,
        "bad-signature",
        401,
        "aifina.auth.unauthenticated",
    )
    .await?;
    let mut bad = card();
    bad["economicDate"] = json!("2026-04-13");
    let wrong = custody(&*h.vault, &ORG.parse()?, bad).await?;
    h.request(app, PATH, &wrong, "register-day", 422, INVALID)
        .await?;
    let mut missing = card();
    missing["salesCateringOwnMinor"] = json!("28150001");
    missing["refunds"] = json!([{"grossMinor":"1","saleKind":"CATERING_OWN","tender":"CASH","originalShiftUlid":"ext_00000000000000000000000099"}]);
    let missing = custody(&*h.vault, &ORG.parse()?, missing).await?;
    h.request(app, PATH, &missing, "missing-original", 422, INVALID)
        .await?;
    let remove = h.fail_insert("cmd_receipt").await?;
    h.request(
        app,
        PATH,
        &source,
        "late-receipt",
        500,
        "aifina.tax.storage_error",
    )
    .await?;
    for t in [
        "fin_posting_group",
        "resto_shift_report",
        "resto_catering_149_status",
        "cmd_receipt WHERE command_type='catering.shift'",
    ] {
        h.count(t, 0).await?;
    }
    h.fixture(&remove).await?;
    if match_bank {
        bank(h).await?;
    }
    let barrier = tokio::sync::Barrier::new(2);
    let race = async |key: &str| {
        barrier.wait().await;
        h.request(app, PATH, &source, key, 200, "").await
    };
    let (a, b) = tokio::join!(race("late-receipt"), race("economic-retry"));
    let first = a?;
    assert_eq!(first, b?);
    if match_bank {
        assert_eq!(
            first["data"]["slipLinks"],
            json!([
                ["ext_00000000000000000000000101", "card"],
                ["ext_00000000000000000000000102", "qr"]
            ])
        );
    }
    h.count("resto_catering_149_status s JOIN tax_pack_install b ON b.content_sha256=s.base_digest AND b.org_id=s.org_id JOIN tax_pack_install r ON r.content_sha256=s.region_digest AND r.org_id=s.org_id WHERE s.region='RU-30' AND s.decision='ELIGIBLE' AND s.valid_through='2026-12-31' AND s.rsv_wage_minor=6000000 AND s.own_net_minor=80000",1).await?;
    let delta = h
        .request(
            app,
            "/api/v1/seams/catering/tax-delta?year=2026",
            &Value::Null,
            "decision",
            200,
            "",
        )
        .await?;
    assert_eq!(delta["decision"], "ELIGIBLE");
    Ok(first)
}

async fn bank(h: &Host) -> Test {
    deduction(h).await?;
    let unit = exempt(h).await?;
    h.fixture(&format!("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id)
        VALUES('{FEE}','{ORG}',1,'vat_purchase_22','BANK-1',1,'2026-04-12','POSTED','RUB',300000,66000,'manual','{{}}',1,'operator',1,'{}')",fixtures::SELLER_PARTY)).await?;
    let registry = |row: &str, r: &Value| -> Test<Value> {
        let evidence = canonicalize_jcs_string(&r["evidenceV2"])?.replace('"', "\"\"");
        let csv = format!(
            "settlement_date,slip_id,network_id,gross_minor,fee_minor,currency,is_sbp,evidence_v2\n2026-04-13,{row},\"{evidence}\"\n"
        );
        Ok(json!({"format":"CSV","fileBase64":STANDARD.encode(csv)}))
    };
    let mut sale = receipt(1, "2026-04-12", 20000000, 19634000, "");
    sale["evidenceV2"] = json!({"channel":"CARD","operation":"SALE","timestampMs":1775980800000_i64,"terminal":"01","rrn":"0001","operationDate":"2026-04-12"});
    let file = registry("card,,20000000,366000,RUB,false", &sale)?;
    let cmd = json!({"accountId":ACCOUNT,"settlementTxId":statement(1),"receipts":[sale],
    "file":file,"feeDocuments":{"card":{"sourceDocId":FEE,"filingUnitId":unit["aggregateId"]}}});
    h.send(RECONCILE, "acquiring-card", cmd).await?;
    let mut sbp = receipt(10, "2026-04-12", 8000000, 7968000, QRC);
    sbp["evidenceV2"] = json!({"channel":"SBP_NSPK_EXEMPT","namespace":"QRC","operation":"SALE","timestampMs":1775980800000_i64,"operationDate":"2026-04-12"});
    let file = registry(&format!("qr,{QRC},8000000,32000,RUB,true"), &sbp)?;
    h.send(
        RECONCILE,
        "sbp",
        json!({"accountId":ACCOUNT,"settlementTxId":statement(2),"file":file,"receipts":[sbp]}),
    )
    .await?;
    let ambiguous = json!({"accountId":ACCOUNT,"settlementTxId":statement(4),"receipts":[receipt(8,"2026-04-11",90000,87800,"0008"),receipt(9,"2026-04-12",90000,87800,"0009")]});
    h.send(RECONCILE, "ambiguous", ambiguous).await?;
    Ok(())
}
pub(super) async fn restart(h: &Host, app: &Router, first: &Value) -> Test {
    let v = custody(&*h.vault, &ORG.parse()?, card()).await?;
    for key in ["late-receipt", "economic-retry", "after-reopen"] {
        let r = h.request(app, PATH, &v, key, 200, "").await?;
        assert_eq!(&r, first);
    }
    let mut bad = card();
    bad["zReportNumber"] = json!(11);
    let changed = custody(&*h.vault, &ORG.parse()?, bad).await?;
    h.request(app, PATH, &changed, "different-digest", 409, MISMATCH)
        .await?;
    let digest = jcs_sha256_hex(&v)?;
    h.count(&format!("resto_shift_report r JOIN fin_entry_seal e ON e.entry_id=r.journal_id AND e.org_id=r.org_id JOIN cmd_receipt c ON c.org_id=r.org_id AND c.payload_sha256=r.source_digest WHERE r.source_digest='{digest}' AND r.cash_minor=150000 AND r.card_minor=20000000 AND r.sbp_minor=8000000 AND r.own_minor=28150000 AND r.currency='RUB'"),1).await?;
    h.count(
        "bnk_acquiring_batch WHERE status='DISCREPANCY_HOLD' AND journal_entry_id IS NULL",
        1,
    )
    .await?;
    h.count("bnk_acquiring_batch WHERE channel_kind='SBP_NSPK_EXEMPT' AND gross_minor=8000000 AND net_minor=7968000 AND fee_gross_minor=32000 AND fee_vat_minor=0 AND status='RECONCILED'",1).await?;
    for (dr, n) in [
        ("51", 19634000),
        ("91.02", 366000),
        ("51", 7968000),
        ("91.02", 32000),
    ] {
        h.count(&format!("fin_journal_corr_pair p JOIN fin_account_version d ON d.id=p.debit_account_ver_id AND d.org_id=p.org_id JOIN fin_account_version c ON c.id=p.credit_account_ver_id AND c.org_id=p.org_id JOIN fin_journal_entry j ON j.org_id=p.org_id AND j.id=p.entry_id JOIN fin_entry_seal s ON s.entry_id=j.id AND s.org_id=j.org_id WHERE j.occurred_on='2026-04-13' AND p.book_code='RSBU' AND d.code='{dr}' AND c.code='57.03' AND p.base_amount_minor={n}"),1).await?;
    }
    assert_eq!(h.one("SELECT CAST(SUM(CASE WHEN l.side='debit' THEN l.amount_minor ELSE -l.amount_minor END) AS TEXT) FROM fin_journal_line l JOIN fin_account_version a ON a.id=l.account_version_id AND a.org_id=l.org_id WHERE a.code='57.03' AND l.book_code='RSBU'").await?,"0");
    fiscal_history(h, app).await
}

async fn fiscal_history(h: &Host, app: &Router) -> Test {
    let id = |n: u32| format!("ext_{n:026}");
    let send = async |n: u32, mut v: Value, reason: &str| -> Test {
        v["shiftUlid"] = json!(id(n));
        v["zReportNumber"] = json!(n);
        let source = custody(&*h.vault, &ORG.parse()?, v).await?;
        let key = format!("fiscal-{n}");
        if reason.is_empty() {
            h.request(app, PATH, &source, &key, 200, "").await?;
        } else {
            let snapshot="SELECT (SELECT count(*) FROM resto_shift_report)||'/'||(SELECT count(*) FROM fin_posting_group)||'/'||
                (SELECT count(*) FROM fin_entry_seal)||'/'||(SELECT count(*) FROM fin_journal_line)||'/'||(SELECT count(*) FROM cmd_receipt)||'/'||
                (SELECT count(*) FROM resto_catering_149_status)||'/'||(SELECT count(*) FROM sys_outbox)";
            let before = h.one(snapshot).await?;
            let problem = h.request(app, PATH, &source, &key, 422, INVALID).await?;
            assert_eq!(problem["detail"], reason, "{key}");
            assert_eq!(h.one(snapshot).await?, before, "{key}");
        }
        Ok(())
    };
    for (i, key, new_ref) in [
        (0usize, "rrn", "0002"),
        (1, "qrcId", "00000000000000000000000000000002"),
    ] {
        let mut v = card();
        let mut slip = v["slips"][i].take();
        slip["receiptUlid"] = json!(id(201));
        v["slips"] = json!([slip]);
        send(
            20 + u32::try_from(i)?,
            v.clone(),
            "duplicate electronic slip",
        )
        .await?;
        slip[key] = json!(new_ref);
        slip["grossMinor"] = json!("1000");
        let mut other = slip.clone();
        other["receiptUlid"] = json!(id(202));
        other["grossMinor"] = json!("2000");
        v["slips"] = json!([slip, other]);
        send(22 + u32::try_from(i)?, v, "duplicate electronic slip").await?;
    }
    let cash = || {
        let mut v = card();
        v["slips"] = json!([]);
        v["tenders"] = json!({"cashMinor":"150000","cardAcquiringMinor":"0","sbpMinor":"0"});
        v["salesCateringOwnMinor"] = json!("150000");
        v
    };
    let mut sale = cash();
    let mut receipt = cash();
    receipt["receiptUlid"] = json!(id(301));
    receipt["timestamp"] = json!("2026-04-12T08:00:00Z");
    sale["receipts"] = json!([receipt]);
    send(30, sale.clone(), "").await?;
    send(30, sale, "").await?;
    let refund = |original, receipt| json!({"grossMinor":"1","saleKind":"CATERING_OWN","tender":"CASH","originalShiftUlid":id(original),"originalReceiptUlid":id(receipt)});
    let mut v = cash();
    v["salesCateringOwnMinor"] = json!("150001");
    for (n, original, receipt) in [(31, 99, 301), (32, 30, 98), (33, 30, 101)] {
        v["refunds"] = json!([refund(original, receipt)]);
        send(n, v.clone(), "unknown original shift or receipt").await?;
    }
    v["salesCateringOwnMinor"] = json!("150002");
    v["refunds"] = json!([refund(30, 301), refund(30, 301)]);
    send(34, v.clone(), "duplicate refund target").await?;
    v["salesCateringOwnMinor"] = json!("150001");
    v["refunds"] = json!([refund(30, 301)]);
    send(35, v.clone(), "").await?;
    send(36, v.clone(), "duplicate refund target").await?;
    v["refunds"] = json!([{"grossMinor":"1","saleKind":"CATERING_OWN","tender":"CARD","origRrn":"0001","originalShiftUlid":id(1),"originalReceiptUlid":id(101)}]);
    send(37, v.clone(), "").await?;
    send(38, v, "duplicate refund target").await?;
    h.count("resto_shift_report WHERE own_refund_minor=1", 2)
        .await
}

async fn deduction(h: &Host) -> Test {
    use aifina_ledger::domain::settlement::TaxPeriodLockState;
    use aifina_store_sqlite::engines::{
        RuVatPackConfig, RuVatSheetKind,
        vat::vat_books_1137_service::{FourDateCutoffInput, VatBooks1137Service},
    };
    let installed = async |column: &str| {
        h.one(&format!("SELECT {column} FROM tax_pack_install WHERE pack_code='pack.ru.vat.2026' AND status='ACTIVE'")).await
    };
    let policy = RuVatPackConfig::from_installed_pack_data(
        &installed("pack_data_jcs").await?,
        &installed("manifest_jcs").await?,
    )?;
    policy.require_kvo("18")?;
    let books = VatBooks1137Service::new(policy);
    let midnight = |day: &str| aifina_core::BusinessDate::parse(day)?.to_utc_midnight_ms();
    let mut input = FourDateCutoffInput {
        title_transfer_date: "2026-03-30".parse()?,
        physical_receipt_date: "2026-03-31".parse()?,
        sf_received_at_ms: midnight("2026-04-25")?,
        org_tz_offset_minutes: 0,
        buyer_consent_at_ms: None,
        is_ukd_decrease: false,
        target_vat_period: "2026-Q1".into(),
        target_sheet_kind: RuVatSheetKind::Main,
        period_lock_status: TaxPeriodLockState::Open,
    };
    let read = |i: &FourDateCutoffInput| books.evaluate_four_date_cutoff(i);
    assert_eq!(read(&input)?.resolved_vat_period, "2026-Q1");
    input.sf_received_at_ms = midnight("2026-04-26")?;
    let refused = |i: &FourDateCutoffInput, code: &str| -> Test {
        let p = read(i).err().ok_or("illegal deduction accepted")?;
        assert_eq!((p.status, p.code.as_str()), (422, code));
        Ok(())
    };
    refused(&input, "aifina.tax.deduction_period_too_early")?;
    input.target_vat_period = "2026-Q2".into();
    assert_eq!(read(&input)?.resolved_vat_period, "2026-Q2");
    input.is_ukd_decrease = true;
    refused(&input, "aifina.tax.missing_buyer_consent")?;
    input.buyer_consent_at_ms = Some(midnight("2026-07-01")?);
    refused(&input, "aifina.tax.buyer_consent_period_mismatch")?;
    input.target_vat_period = "2026-Q3".into();
    assert_eq!(read(&input)?.resolved_vat_period, "2026-Q3");
    Ok(())
}

async fn exempt(h: &Host) -> Test<Value> {
    let settings = json!({"taxRegimeCode":"USN","headcount":1,"residualAssets":seed::money(0)});
    h.fixture(&format!(
        "UPDATE core_organization SET settings='{}' WHERE id='{ORG}'",
        canonicalize_jcs_string(&settings)?
    ))
    .await?;
    let unit=h.send("tax.provision_filing_unit","bank-exempt",json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_exempt","period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"})).await?;
    Ok(unit)
}

// Acquiring emits a cash-basis split, while tax.commit requires a separately
// sealed legal source. Exercise that boundary in the other upgraded catalog,
// without adding a second bank debit to the settlement ledger.
pub(super) async fn cash_book(root: &Path, db: Option<&TestDatabase>, gross: i64) -> Test {
    use aifina_testkit::journal_fixture::*;
    let h = Host::open(root, "restaurant", db).await?;
    let app = h.app(true).await?;
    install(&h).await?;
    let first = fiscal(&h, &app, false).await?;
    let unit = exempt(&h).await?;
    let day = "2026-04-13";
    let doc = "doc_00000000000000000000000413";
    let entry = "jrn_00000000000000000000000413";
    let mut posting = JournalFixture::new(ORG, ACTOR, entry, day, CASH_VERSION, RECEIVABLE_VERSION);
    posting.document = Some(doc.parse()?);
    posting.amount = gross;
    posting.statutory = true;
    let accounts = cash_and_receivable_accounts(ORG, "RUB").replace("'51'", "'51.01'");
    h.fixture(&format!("{accounts}
        INSERT INTO doc_header(org_id,id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision,posted_at,posted_by)
        VALUES('{ORG}','{doc}',1,'cash_receipt','ACQ-1',1,'{day}','POSTED','RUB',{gross},0,'manual','{{}}',1,1,'{ACTOR}'); {}",posting.sql()?.complete())).await?;
    h.send(
        "tax.commit",
        "settled-card-tax",
        json!({"sourceDocId":doc,"filingUnitId":unit["aggregateId"]}),
    )
    .await?;
    drop(app);
    h.shutdown().await?;
    let h = Host::open(root, "restaurant", db).await?;
    h.count(&format!("ru_usn_kudir_entry k JOIN tax_event t ON t.id=k.tax_event_id AND t.org_id=k.org_id WHERE k.operation_date='2026-04-13' AND k.income_gr4_minor=20000000 AND k.expense_gr5_minor=0 AND k.currency_code='RUB' AND k.entry_category='CASH_INCOME' AND k.source_entry_id='{entry}' AND t.source_doc_id='{doc}'"),1).await?;
    let app = h.app(false).await?;
    let source = custody(&*h.vault, &ORG.parse()?, card()).await?;
    let replay = h
        .request(&app, PATH, &source, "after-reopen", 200, "")
        .await?;
    assert_eq!(first, replay);
    drop(app);
    h.shutdown().await
}
