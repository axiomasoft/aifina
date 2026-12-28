//! Caller-level safety tests for complete-mode bank statement import (B24 / FULL-01).
use super::{Account, import_file, merge};
use crate::adapters::tax::{self, transaction::Transaction as SqlTx};
use crate::engines::bank::storage::{FULL_MODE_ENABLED, enqueue};
use base64::{Engine, engine::general_purpose::STANDARD};
use aifina_core::{
    ActorId, BusinessDate, CommandReceiptId, CurrencyCode, DateRange, Money, OrgId, PaymentId,
    PrefixedUlid, SessionId, TenantCtx,
};
use aifina_ports::{BankStatementEntryStatus, RawBankStatementBatch, RawBankStatementEntry};
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::json;
use std::collections::BTreeMap;
use aifina_treasury::adapters::bank::statement::IMPORT;

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;
const ACC20: &str = "40702810200000000001";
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
        "actorId": ActorId::from_parts(1, 0, 1),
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
        params![org.as_str(), acc.as_str(), cid.as_str(), ACC20],
    )?;
    tx.commit()?;
    Ok((conn, ctx, cid, acc))
}

fn twin(ext: &str, purpose: &str) -> Result<RawBankStatementEntry, Err> {
    Ok(RawBankStatementEntry {
        external_entry_id: ext.into(),
        provider_tx_id_mutable: true,
        rrn: None,
        sbp_trx_id: None,
        settled_rail: None,
        status: BankStatementEntryStatus::PostedSettled,
        booking_date: BusinessDate::parse(DAY1)?,
        amount: Money::new(7_000_000, CurrencyCode::RUB)?,
        is_credit: false,
        counterparty_name: "Vendor".into(),
        counterparty_inn: "7707083893".into(),
        purpose: purpose.into(),
        occurrence_seq: 0,
    })
}

#[tokio::test]
async fn full01_incomplete_period_reordered_twins_and_rollback_gate() -> TestResult {
    let (mut conn, ctx, cid, acc_id) = setup()?;
    let d1 = BusinessDate::parse(DAY1)?;

    // 1. Multi-day file lacking daily balance evidence is rejected BEFORE merge (0 rows written).
    let incomplete_file = format!(
        "1CClientBankExchange\nКодировка=UTF-8\n\
СекцияРасчСчет\nРасчСчет={ACC20}\nДатаНачала=21.12.2026\nДатаКонца=22.12.2026\n\
НачальныйОстаток=420000.00\nКонечныйОстаток=420000.00\nКонецРасчСчет\nКонецФайла\n"
    );
    let incomplete_req = json!({
        "connectionId": cid,
        "format": "CLIENT_BANK",
        "period": { "start": DAY1, "end": "2026-12-22" },
        "fileBase64": STANDARD.encode(&incomplete_file),
    })
    .to_string();
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = enqueue(
            &mut SqlTx(&tx),
            &ctx,
            IMPORT,
            &incomplete_req,
            "k-inc",
            1000,
        )
        .await
        .expect_err("incomplete multi-day period must refuse complete-mode merge");
        assert_eq!(
            (err.status, err.code.as_str()),
            (422, "aifina.bank.incomplete_statement_period")
        );
    }
    let tx_count: i64 =
        conn.query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r.get(0))?;
    assert_eq!(tx_count, 0);

    // 2. Rollback gate stops complete-mode import with 409 before parsing or writing.
    FULL_MODE_ENABLED
        .scope(false, async {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let err = import_file(&mut SqlTx(&tx), &ctx, &incomplete_req)
                .await
                .expect_err("disabled full mode must fail");
            assert_eq!(
                (err.status, err.code.as_str()),
                (409, "aifina.bank.full_mode_disabled")
            );
            Ok::<(), Err>(())
        })
        .await?;

    // 3. Reordered unreferenced twins where row 0 holds a journal link MUST refuse positional merge.
    let account = Account {
        id: acc_id,
        currency: CurrencyCode::RUB,
        exponent: 2,
    };
    let seeded = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![twin("tmp-1", "Identical A")?, twin("tmp-2", "Identical B")?],
    };
    let journal_id = PrefixedUlid::from_parts("jrn", 1, 0, 77)?;
    let gl_id = PrefixedUlid::from_parts("acc", 1, 0, 77)?;
    let ver_id = PrefixedUlid::from_parts("acv", 1, 0, 77)?;
    let line_dr = PrefixedUlid::from_parts("jrn", 1, 0, 78)?;
    let line_cr = PrefixedUlid::from_parts("jrn", 1, 0, 79)?;
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        merge(
            &mut SqlTx(&tx),
            &ctx,
            &account,
            &seeded,
            BTreeMap::new(),
            None,
            false,
        )
        .await?;
        let first_id: String = tx.query_row(
            "SELECT id FROM bnk_statement_tx ORDER BY occurrence_seq ASC LIMIT 1",
            [],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,'51.1','RSBU','active','RUB','2026-01-01')",
            params![ctx.org_id.as_str(), gl_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_account_version(id,org_id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at,is_pre_tax_profit) VALUES(?1,?2,1,?3,'51.1','balance','active',1,'{}','/','2026-01-01',1,0)",
            params![ver_id.as_str(), ctx.org_id.as_str(), gl_id.as_str()],
        )?;
        tx.execute(
            "INSERT INTO fin_journal_entry(id,org_id,created_at,seal_entry_id,book_code,occurred_on,posting_period,posted_at,description,entry_kind,is_red_storno,posted_by,functional_currency,recon_bridge_code)
             VALUES(?1,?2,1,?1,'RSBU',?3,'2026-12',1,'Bank link','regular',0,'usr_01','RUB','IDENTICAL')",
            params![journal_id.as_str(), ctx.org_id.as_str(), DAY1],
        )?;
        for (lid, ln, side) in [(line_dr, 1_i64, "debit"), (line_cr, 2_i64, "credit")] {
            tx.execute(
                "INSERT INTO fin_journal_line(id,org_id,created_at,entry_id,book_code,line_no,side,account_version_id,amount_minor,currency,base_amount_minor,qty_micro,is_red_storno,is_sensitive_entry,nu_amount_minor,recon_bridge_code)
                 VALUES(?1,?2,1,?3,'RSBU',?4,?5,?6,100,'RUB',100,0,0,0,0,'IDENTICAL')",
                params![lid.as_str(), ctx.org_id.as_str(), journal_id.as_str(), ln, side, ver_id.as_str()],
            )?;
        }
        tx.execute(
            "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) VALUES(?1,?2,1,'usr_01')",
            params![ctx.org_id.as_str(), journal_id.as_str()],
        )?;
        tx.execute(
            "UPDATE bnk_statement_tx SET journal_entry_id=?1 WHERE org_id=?2 AND id=?3",
            params![journal_id.as_str(), ctx.org_id.as_str(), first_id],
        )?;
        tx.commit()?;
    }

    let reordered = RawBankStatementBatch {
        account20: ACC20.into(),
        period: DateRange::new(d1, d1)?,
        entries: vec![twin("tmp-2", "Identical B")?, twin("tmp-1", "Identical A")?],
    };
    {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let err = merge(
            &mut SqlTx(&tx),
            &ctx,
            &account,
            &reordered,
            BTreeMap::new(),
            None,
            false,
        )
        .await
        .expect_err("permuted unreferenced twins must refuse complete-mode merge");
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.bank.unproven_statement_order")
        );
    }
    let count_after: i64 =
        conn.query_row("SELECT count(*) FROM bnk_statement_tx", [], |r| r.get(0))?;
    let linked_ext: String = conn.query_row(
        "SELECT provider_tx_id FROM bnk_statement_tx WHERE journal_entry_id=?1",
        params![journal_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(count_after, 2);
    assert_eq!(linked_ext, "tmp-1");
    Ok(())
}
