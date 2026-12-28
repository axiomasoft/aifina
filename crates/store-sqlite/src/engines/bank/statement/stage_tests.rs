use super::{classify_account, stage_file_preview};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::storage::enqueue;
use base64::{Engine, engine::general_purpose::STANDARD};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::PathBuf;
use aifina_treasury::{
    dedup::{StatementDedupEngine, StatementScope},
    statement_import::{
        CoverageStatus, EntryDisposition, ImportContractPolicy, STAGE_FILE_COMMAND,
    },
};

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;
const ACC_S: &str = "40702810200000000001";
const ACC_X: &str = "40702810200000009999";
const DAY1: &str = "2026-12-21";

fn setup() -> Result<(Connection, TenantCtx, PaymentId, PrefixedUlid), Err> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON;")?;
    let org = OrgId::from_parts(1, 0, 1);
    let cid = PaymentId::from_parts(1, 0, 9);
    let acc = PrefixedUlid::from_parts("pay", 1, 0, 1)?;
    let tenant = "ten_01J00000000000000000000001";
    let ctx: TenantCtx = serde_json::from_value(json!({
        "tenantId": tenant,
        "orgId": org,
        "actorId": ActorId::generate(),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": "standalone_owner",
        "policyEpoch": 1,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": "*",
        "readSensitive": true
    }))?;
    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    tx.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![org.as_str(), tenant],
    )?;
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_connection(org_id,id,igk_contract_id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES(?1,?2,?3,'tochka',4000000000000,'sec_01J00000000000000000000001')",
        params![org.as_str(), cid.as_str(), PrefixedUlid::from_parts("ext", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",
        params![org.as_str(), acc.as_str(), cid.as_str(), ACC_S],
    )?;
    tx.commit()?;
    Ok((conn, ctx, cid, acc))
}

fn db_counts(conn: &Connection) -> Result<(i64, i64, i64, i64), Err> {
    Ok(conn.query_row(
        "SELECT (SELECT count(*) FROM bnk_statement_import),
                (SELECT count(*) FROM bnk_statement_tx),
                (SELECT count(*) FROM bnk_daily_balance),
                (SELECT count(*) FROM fin_journal_entry)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?)
}

#[tokio::test]
async fn z108_empty_file_confirmed_empty_day_and_missing_pair() -> TestResult {
    let (conn, ctx, cid, _) = setup()?;
    let empty_req = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": STANDARD.encode(""),
        "contractVersion": "2"
    })
    .to_string();
    let err = enqueue(
        &mut SqlTx(&conn),
        &ctx,
        STAGE_FILE_COMMAND,
        &empty_req,
        "k-empty",
        1000,
    )
    .await
    .expect_err("zero-length file must fail");
    assert_eq!(
        (err.status, err.code.as_str()),
        (422, "aifina.bank.empty_statement_file")
    );
    assert_eq!(db_counts(&conn)?, (0, 0, 0, 0));

    // Empty day WITH confirmed opening == closing balance pair -> CONFIRMED_EMPTY_DAY.
    let with_pair = format!(
        "1CClientBankExchange\nКодировка=UTF-8\nСекцияРасчСчет\nРасчСчет={ACC_S}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=420000.00\nКонечныйОстаток=420000.00\nКонецРасчСчет\nКонецФайла\n"
    );
    let req_pair = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": STANDARD.encode(with_pair),
        "contractVersion": "2"
    })
    .to_string();
    let preview: Value = serde_json::from_str(
        &enqueue(
            &mut SqlTx(&conn),
            &ctx,
            STAGE_FILE_COMMAND,
            &req_pair,
            "k-pair",
            1000,
        )
        .await?,
    )?;
    assert_eq!(preview["state"], "REVIEWED");
    assert_eq!(preview["accounts"][0]["coverage"], "CONFIRMED_EMPTY_DAY");
    assert_eq!(preview["accounts"][0]["items"], json!([]));
    assert_eq!(preview["legacyFallbackUsed"], false);
    assert_eq!(db_counts(&conn)?, (0, 0, 0, 0));

    // Multi-day section WITHOUT daily balance pair -> MISSING_EVIDENCE (not zero turnover!).
    let no_pair = format!(
        "1CClientBankExchange\nКодировка=UTF-8\nСекцияРасчСчет\nРасчСчет={ACC_S}\nДатаНачала=20.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=420000.00\nКонечныйОстаток=420000.00\nКонецРасчСчет\nКонецФайла\n"
    );
    let req_no_pair = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": "2026-12-20", "end": DAY1 },
        "fileBase64": STANDARD.encode(no_pair),
        "contractVersion": "2"
    })
    .to_string();
    let preview2: Value = serde_json::from_str(
        &enqueue(
            &mut SqlTx(&conn),
            &ctx,
            STAGE_FILE_COMMAND,
            &req_no_pair,
            "k-nopair",
            1000,
        )
        .await?,
    )?;
    assert_eq!(preview2["accounts"][0]["coverage"], "MISSING_EVIDENCE");
    assert_eq!(db_counts(&conn)?, (0, 0, 0, 0));

    // FILE-02: Multi-day period (20..=22) with only day 20 confirmed -> PARTIAL (never COMPLETE or CONFIRMED_EMPTY_DAY!).
    let d20 = BusinessDate::parse("2026-12-20")?;
    let d22 = BusinessDate::parse("2026-12-22")?;
    let scope = StatementScope {
        org: OrgId::from_parts(1, 0, 1),
        account: PrefixedUlid::from_parts("pay", 1, 0, 1)?,
    };
    let mut partial_pairs = std::collections::BTreeMap::new();
    let bal = aifina_core::WireMoney::new(42_000_000, CurrencyCode::RUB);
    partial_pairs.insert(d20, [bal, bal]);
    let partial_cov = classify_account(
        &scope,
        PaymentId::from_parts(1, 0, 1),
        ACC_S,
        CurrencyCode::RUB,
        &[],
        Some(&partial_pairs),
        &DateRange::new(d20, d22)?,
        &[],
    )?;
    assert_eq!(partial_cov.coverage, CoverageStatus::Partial);
    Ok(())
}

#[tokio::test]
async fn z109_client_bank_and_camt_preview_unknown_account_and_failures_leave_zero_rows()
-> TestResult {
    let (conn, ctx, cid, _) = setup()?;
    let client_bank = format!(
        "1CClientBankExchange\nКодировка=UTF-8\n\
СекцияРасчСчет\nРасчСчет={ACC_S}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=420000.00\nКонечныйОстаток=280000.00\nКонецРасчСчет\n\
СекцияДокумент=Платежное поручение\nНомер=1\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACC_S}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=Landlord\nНазначениеПлатежа=Rent\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=2\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACC_S}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=Service\nНазначениеПлатежа=One-off\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=3\nДата=21.12.2026\nСумма=1000.00\nПлательщикСчет={ACC_S}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=BadDate\nНазначениеПлатежа=Broken\nДатаСписано=99.13.2026\nКонецДокумента\n\
СекцияРасчСчет\nРасчСчет={ACC_X}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=100.00\nКонечныйОстаток=100.00\nКонецРасчСчет\n\
КонецФайла\n"
    );
    let req = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": STANDARD.encode(&client_bank),
        "intentKey": "z109-v1",
        "contractVersion": "2"
    })
    .to_string();
    let preview: Value = serde_json::from_str(
        &enqueue(
            &mut SqlTx(&conn),
            &ctx,
            STAGE_FILE_COMMAND,
            &req,
            "k-z109",
            1000,
        )
        .await?,
    )?;
    let v1_id = preview["attemptId"]
        .as_str()
        .ok_or("missing attemptId")?
        .to_owned();
    let accounts = preview["accounts"].as_array().ok_or("accounts array")?;
    let acc_s = accounts
        .iter()
        .find(|a| a["account20"] == ACC_S)
        .ok_or("missing S")?;
    let acc_x = accounts
        .iter()
        .find(|a| a["account20"] == ACC_X)
        .ok_or("missing X")?;
    // Two valid lines on S totaling 14000000 + 1 localized invalid_booking_date rejected line + unknown account X.
    assert_eq!(acc_s["coverage"], "PARTIAL");
    assert_eq!(
        acc_s["totalsByCurrency"]["RUB"]["newOutflow"]["minor"],
        "14000000"
    );
    assert_eq!(acc_s["items"].as_array().map(Vec::len), Some(3));
    assert_eq!(acc_s["items"][2]["disposition"], "REJECTED");
    assert_eq!(acc_s["items"][2]["reasonCode"], "invalid_booking_date");
    assert_eq!(acc_x["unknownAccount"], true);
    assert_eq!(db_counts(&conn)?, (0, 0, 0, 0));

    // FILE-01: Re-reading by intent returns same attemptId, sections, rawBatches, and lineErrors.
    let reread: Value = serde_json::from_str(
        &crate::engines::bank::storage::query(
            &mut SqlTx(&conn),
            &ctx,
            aifina_treasury::statement_import::LOOKUP_BY_INTENT_QUERY,
            &json!({ "intentKey": "z109-v1" }).to_string(),
        )
        .await?,
    )?;
    assert_eq!(reread["aggregateId"], v1_id);
    assert_eq!(reread["sections"].as_array().map(Vec::len), Some(2));
    assert_eq!(reread["lineErrors"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        reread["rawBatches"][0]["entries"].as_array().map(Vec::len),
        Some(2)
    );

    // FILE-01: Corrected source links to v1 via supersedesIntentKey (sourceVersion=2) and cancels cleanly.
    let fixed_bank = format!(
        "1CClientBankExchange\nКодировка=UTF-8\n\
СекцияРасчСчет\nРасчСчет={ACC_S}\nДатаНачала=21.12.2026\nДатаКонца=21.12.2026\nНачальныйОстаток=420000.00\nКонечныйОстаток=280000.00\nКонецРасчСчет\n\
СекцияДокумент=Платежное поручение\nНомер=1\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACC_S}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=Landlord\nНазначениеПлатежа=Rent\nДатаСписано=21.12.2026\nКонецДокумента\n\
СекцияДокумент=Платежное поручение\nНомер=2\nДата=21.12.2026\nСумма=70000.00\nПлательщикСчет={ACC_S}\nПолучательСчет=40702810200000000100\nПолучательИНН=7707083893\nПолучатель=Service\nНазначениеПлатежа=One-off\nДатаСписано=21.12.2026\nКонецДокумента\n\
КонецФайла\n"
    );
    let req_v2 = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": STANDARD.encode(fixed_bank),
        "intentKey": "z109-v2",
        "supersedesIntentKey": "z109-v1",
        "contractVersion": "2"
    })
    .to_string();
    let preview_v2: Value = serde_json::from_str(
        &enqueue(
            &mut SqlTx(&conn),
            &ctx,
            STAGE_FILE_COMMAND,
            &req_v2,
            "k-z109-v2",
            1100,
        )
        .await?,
    )?;
    assert_eq!(preview_v2["sourceVersion"], 2);
    assert_eq!(preview_v2["supersedesAttemptId"], v1_id);
    assert_eq!(preview_v2["accounts"][0]["coverage"], "COMPLETE");
    let cancelled: Value = serde_json::from_str(
        &enqueue(
            &mut SqlTx(&conn),
            &ctx,
            aifina_treasury::statement_import::CANCEL_COMMAND,
            &json!({ "intentKey": "z109-v2" }).to_string(),
            "k-z109-cancel",
            1200,
        )
        .await?,
    )?;
    assert_eq!(cancelled["state"], "CANCELLED");
    assert_eq!(db_counts(&conn)?, (0, 0, 0, 0));

    // Rollback format gate: disabling CLIENT_BANK rejects new staging with 409 while history stays readable.
    crate::engines::bank::storage::ALLOWED_FILE_FORMATS
        .scope(vec![aifina_ports::tabular::BankFileFormat::Camt], async {
            let err = enqueue(
                &mut SqlTx(&conn),
                &ctx,
                STAGE_FILE_COMMAND,
                &json!({
                    "connectionId": cid,
                    "format": "CLIENT_BANK",
                    "period": { "start": DAY1, "end": DAY1 },
                    "fileBase64": STANDARD.encode(&client_bank),
                    "intentKey": "z109-blocked-fmt",
                    "contractVersion": "2"
                })
                .to_string(),
                "k-fmt-off",
                1250,
            )
            .await
            .expect_err("disabled format must fail");
            assert_eq!(
                (err.status, err.code.as_str()),
                (409, "aifina.bank.format_disabled")
            );
            let hist = crate::engines::bank::storage::query(
                &mut SqlTx(&conn),
                &ctx,
                aifina_treasury::statement_import::LOOKUP_BY_INTENT_QUERY,
                &json!({ "intentKey": "z109-v1" }).to_string(),
            )
            .await?;
            assert!(hist.contains(&v1_id));
            Ok::<(), Err>(())
        })
        .await?;

    // Broken container rejected as whole file with zero rows.
    let broken = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": STANDARD.encode("NOT A BANK FILE"),
        "contractVersion": "2"
    })
    .to_string();
    assert!(
        enqueue(
            &mut SqlTx(&conn),
            &ctx,
            STAGE_FILE_COMMAND,
            &broken,
            "k-bad",
            1000
        )
        .await
        .is_err()
    );
    assert_eq!(db_counts(&conn)?, (0, 0, 0, 0));

    // Disabled parser binary returns 503 (using a distinct intent key so idempotency doesn't replay z109-v1).
    let missing_req = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": STANDARD.encode(&client_bank),
        "intentKey": "z109-missing-parser",
        "contractVersion": "2"
    })
    .to_string();
    let err = stage_file_preview(
        &mut SqlTx(&conn),
        &ctx,
        &missing_req,
        &ImportContractPolicy::v2_enabled(),
        Some(PathBuf::from("/nonexistent/aifina-parser-worker")),
    )
    .await
    .expect_err("missing parser must fail closed");
    assert_eq!(
        (err.status, err.code.as_str()),
        (503, "aifina.parser.unavailable")
    );

    // Oversized base64 rejected with 413 before spawning worker.
    let huge = "A".repeat(aifina_parser_sandbox::ipc::MAX_IPC_FRAME_BYTES.div_ceil(3) * 4 + 4);
    let huge_req = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": huge,
        "contractVersion": "2"
    })
    .to_string();
    let err = enqueue(
        &mut SqlTx(&conn),
        &ctx,
        STAGE_FILE_COMMAND,
        &huge_req,
        "k-huge",
        1000,
    )
    .await
    .expect_err("oversized file must fail");
    assert_eq!(
        (err.status, err.code.as_str()),
        (413, "aifina.bank.statement_too_large")
    );

    // Rollback: disabled version rejects new staging writes.
    let disabled = ImportContractPolicy::v2_enabled().rollback_disable_v2_announcement();
    let err = stage_file_preview(&mut SqlTx(&conn), &ctx, &req, &disabled, None)
        .await
        .expect_err("disabled version must fail");
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.bank.import_version_disabled")
    );

    // CAMT XML sample also stages cleanly with zero DB writes.
    let camt = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Document xmlns="urn:iso:std:iso:20022:tech:xsd:camt.053.001.08"><BkToCstmrStmt><Stmt>
<Id>S1</Id><FrToDt><FrDtTm>2026-12-21T00:00:00Z</FrDtTm><ToDtTm>2026-12-21T23:59:59Z</ToDtTm></FrToDt>
<Acct><Id><Othr><Id>{ACC_S}</Id></Othr></Id><Ccy>RUB</Ccy></Acct>
<Bal><Tp><CdOrPrtry><Cd>OPBD</Cd></CdOrPrtry></Tp><Amt Ccy="RUB">420000.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-12-21</Dt></Dt></Bal>
<Bal><Tp><CdOrPrtry><Cd>CLBD</Cd></CdOrPrtry></Tp><Amt Ccy="RUB">350000.00</Amt><CdtDbtInd>CRDT</CdtDbtInd><Dt><Dt>2026-12-21</Dt></Dt></Bal>
<Ntry><NtryRef>camt-1</NtryRef><Amt Ccy="RUB">70000.00</Amt><CdtDbtInd>DBIT</CdtDbtInd><Sts><Cd>BOOK</Cd></Sts><BookgDt><Dt>2026-12-21</Dt></BookgDt><NtryDtls><TxDtls><RltdPties><Cdtr><Nm>Landlord</Nm><Id><OrgId><Othr><Id>7707083893</Id></Othr></OrgId></Id></Cdtr></RltdPties><RmtInf><Ustrd>Rent</Ustrd></RmtInf></TxDtls></NtryDtls></Ntry>
</Stmt></BkToCstmrStmt></Document>"#
    );
    let camt_req = json!({
        "connectionId": cid,
        "format": "CAMT",
        "period": { "start": DAY1, "end": DAY1 },
        "fileBase64": STANDARD.encode(camt),
        "contractVersion": "2"
    })
    .to_string();
    let camt_preview: Value = serde_json::from_str(
        &enqueue(
            &mut SqlTx(&conn),
            &ctx,
            STAGE_FILE_COMMAND,
            &camt_req,
            "k-camt",
            1000,
        )
        .await?,
    )?;
    assert_eq!(camt_preview["accounts"][0]["coverage"], "COMPLETE");
    assert_eq!(
        camt_preview["accounts"][0]["totalsByCurrency"]["RUB"]["newOutflow"]["minor"],
        "7000000"
    );
    assert_eq!(db_counts(&conn)?, (0, 0, 0, 0));
    Ok(())
}

#[test]
fn z117_six_item_disposition_totals_never_mix_new_and_duplicate() -> TestResult {
    let d1 = BusinessDate::parse(DAY1)?;
    let d_out = BusinessDate::parse("2026-12-22")?;
    let period = DateRange::new(d1, d1)?;
    let scope = StatementScope {
        org: OrgId::from_parts(1, 0, 1),
        account: PrefixedUlid::from_parts("pay", 1, 0, 1)?,
    };
    let mk = |ext: &str,
              mut_id: bool,
              date: BusinessDate,
              minor: i64|
     -> Result<RawBankStatementEntry, Err> {
        Ok(RawBankStatementEntry {
            external_entry_id: ext.into(),
            provider_tx_id_mutable: mut_id,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PostedSettled,
            booking_date: date,
            amount: Money::new(minor, CurrencyCode::RUB)?,
            is_credit: false,
            counterparty_name: "Vendor".into(),
            counterparty_inn: "7707083893".into(),
            purpose: "Payment".into(),
            occurrence_seq: 0,
        })
    };
    let prior_dup = mk("dup-1", false, d1, 50_000)?;
    let prior_ambig = mk("old-mut", true, d1, 60_000)?;
    let mut seq = 1u64;
    let prior =
        StatementDedupEngine::merge(&scope, &[], &[prior_dup.clone(), prior_ambig], || {
            seq += 1;
            PaymentId::from_parts(1, 0, seq).into()
        })?;
    let mut no_article = mk("no-article", false, d1, 25_000)?;
    no_article.purpose = "   ".into();
    let incoming = vec![
        mk("new-r", false, d1, 7_000_000)?,
        mk("new-u", false, d1, 7_000_000)?,
        prior_dup,
        mk("new-mut", true, d1, 60_000)?,
        no_article,
        mk("bad-date", false, d_out, 10_000)?,
    ];
    let out = classify_account(
        &scope,
        PaymentId::from_parts(1, 0, 1),
        ACC_S,
        CurrencyCode::RUB,
        &incoming,
        None,
        &period,
        &prior,
    )?;
    assert_eq!(out.items.len(), 6);
    assert_eq!(out.coverage, CoverageStatus::MissingEvidence);
    assert_eq!(out.items[0].disposition, EntryDisposition::New);
    assert_eq!(out.items[1].disposition, EntryDisposition::New);
    assert_eq!(out.items[2].disposition, EntryDisposition::Duplicate);
    assert_eq!(out.items[3].disposition, EntryDisposition::PendingReview);
    assert_eq!(
        out.items[3].reason_code.as_deref(),
        Some("ambiguous_economic_match")
    );
    assert_eq!(out.items[4].disposition, EntryDisposition::PendingReview);
    assert_eq!(out.items[4].reason_code.as_deref(), Some("missing_article"));
    assert_eq!(out.items[5].disposition, EntryDisposition::Rejected);
    let rub = &out.totals_by_currency["RUB"];
    assert_eq!(rub.new_outflow.minor, 14_000_000);
    assert_eq!(rub.duplicate_outflow.minor, 50_000);
    Ok(())
}
