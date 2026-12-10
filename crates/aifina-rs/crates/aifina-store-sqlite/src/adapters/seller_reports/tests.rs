use super::*;
use crate::{
    adapters::{journal, tax},
    local_vault_cas_adapter::LocalVaultCasAdapter,
};
use aifina_config_marketplaces::report::{Report, fingerprint, retain_source};
use aifina_core::*;
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_testkit::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, TransactionBehavior, params};
use std::sync::Mutex;

type Test<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;
const DAY: &str = "2026-03-06";
const NOW: i64 = 1_772_755_200_000;
struct Writer(Mutex<Connection>);
impl Writer {
    fn with<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut conn = self.0.lock().map_err(invalid)?;
        f(&mut conn)
    }
}
impl CommandBus for Writer {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt>> {
        Box::pin(async move {
            self.with(|db| {
                let tx = db
                    .transaction_with_behavior(TransactionBehavior::Immediate)
                    .map_err(invalid)?;
                let key = &cmd.command_key;
                let raw = tax::command(&tx, ctx, key, &cmd.payload, &cmd.idempotency_key, NOW)?;
                tx.commit().map_err(invalid)?;
                Ok(CommandReceipt {
                    cmd_receipt_id: ctx.correlation_id.clone(),
                    status_code: 200,
                    data: serde_json::from_str(&raw).map_err(invalid)?,
                    idempotency_replayed: false,
                })
            })
        })
    }
}
impl SemanticQuery for Writer {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage>> {
        Box::pin(async move { self.with(|db| tax::query(db, ctx, &q.view_key, &q.filters, NOW)) })
    }
}
struct Fixture {
    writer: Writer,
    ctx: TenantCtx,
    doc: DocumentId,
    cab: PrefixedUlid,
    contract: PrefixedUlid,
    key: ed25519_dalek::SigningKey,
    cas: LocalVaultCasAdapter,
    _dir: tempfile::TempDir,
}
impl Fixture {
    fn new() -> Test<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        db.execute_batch(include_str!(
            "../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        db.execute_batch("BEGIN IMMEDIATE")?;
        journal::apply_journal_migration(&db)?;
        let ctx = TenantCtx {
            org_id: OrgId::generate(),
            tenant_id: TenantId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "standalone_owner".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            correlation_id: CommandReceiptId::generate(),
            policy_epoch: 1,
            staff_epoch: 1,
        };
        let org = ctx.org_id.as_str();
        let cab = PrefixedUlid::generate("cab")?;
        let contract = PrefixedUlid::generate("ctr")?;
        let doc = DocumentId::generate();
        let party = PartyId::generate();
        let key = aifina_testkit::license::test_signing_key();
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
            VALUES(?1,?2,1,'Company','US','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",(org,ctx.tenant_id.as_str()))?;
        db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
            VALUES(?1,?2,1,'org','Seller','seller','{}',1,0,'/')",(org,party.as_str()))?;
        db.execute("INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active)
            VALUES(?1,?2,1,?3,'1',?4,'RUB',1)",params![org,contract.as_str(),party.as_str(),DAY])?;
        db.execute("INSERT INTO doc_header(org_id,id,created_at,doc_type,doc_date,economic_date,contract_id,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision)
            VALUES(?1,?2,1,'SELLER_REPORT',1,?3,?4,'DRAFT','RUB',10000,0,'IMPORT','{}',1)",params![org,doc.as_str(),DAY,contract.as_str()])?;
        db.execute("INSERT INTO mkt_seller_account(org_id,id,profile,external_cabinet_id,credential_ref,source_verifying_key,contract_id,payer_identifier)
            VALUES(?1,?2,'profile','cabinet','vault:credential',?3,?4,'12345')",params![org,cab.as_str(),STANDARD.encode(key.verifying_key().as_bytes()),contract.as_str()])?;
        db.execute_batch(&cash_and_receivable_accounts(org, "RUB").replace("'62'", "'76.09'"))?;
        db.execute_batch("COMMIT")?;
        let dir = tempfile::tempdir()?;
        let cas = LocalVaultCasAdapter::new(dir.path(), [7; 32].into())?;
        Ok(Self {
            writer: Writer(Mutex::new(db)),
            ctx,
            doc,
            cab,
            contract,
            key,
            cas,
            _dir: dir,
        })
    }
    fn filter(&self) -> Value {
        json!({"cabinetId":self.cab,"externalReportId":"report"})
    }
    async fn get(&self) -> Test<Value> {
        let request = QueryRequest {
            view_key: GET.into(),
            filters: self.filter(),
            limit: 10,
            cursor: None,
        };
        Ok(self.writer.execute(&self.ctx, request).await?.data)
    }
    async fn write(&self, key: &str, fields: Value) -> Result<Value> {
        let mut cmd = self.filter();
        for (k, v) in fields
            .as_object()
            .ok_or_else(|| invalid("command fields"))?
        {
            cmd[k] = v.clone();
        }
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        let request = CommandEnvelope {
            command_key: key.into(),
            idempotency_key: ctx.correlation_id.to_string(),
            payload: cmd,
        };
        let receipt = self.writer.dispatch(&ctx, request).await?;
        Ok(receipt.data)
    }
    async fn stage(
        &self,
        control: i64,
        net: i64,
        status: &str,
        terminal: bool,
        empty: bool,
    ) -> Test {
        let date = BusinessDate::parse(DAY)?;
        let period = DateRange::new(date, date)?;
        let money = |n| WireMoney::new(n, CurrencyCode::RUB);
        let report = Report {
            default_segment: None,
            id: "report".into(),
            dates: period,
            controls: Controls {
                for_pay: money(control),
                bank_payout: money(10000),
            },
        };
        let mut lines = Vec::new();
        let mut identities = Vec::new();
        if !empty {
            let fp = fingerprint(&self.ctx.org_id, "profile", &["line-1"])?;
            lines.push(serde_json::from_value(json!({"fingerprint":fp,"operation":"SALE","buyerSegment":"B2C_KVO26","qtyMicro":"1000000","netForPay":money(net),"paymentStatus":status}))?);
            identities.push(vec!["line-1".into()]);
        }
        let bytes = canonicalize_jcs_bytes(&(status, net, &lines))?;
        let stored = retain_source(
            &self.cas,
            &self.ctx.org_id,
            &bytes,
            "application/json",
            jiff::Timestamp::from_millisecond(NOW)?,
        )
        .await?;
        let source = SourcePage {
            custody_sha256: stored.sha256_hex.clone(),
            document_id: self.doc.clone(),
            period,
            payout_due_on: date,
            identities,
            previous_next_cursor: empty.then(|| "page-2".into()),
            retention_code: Some("FEE-8".into()),
        };
        let bus = SourcePageBus {
            writer: &self.writer,
            custody: &self.cas,
            signer: &self.key,
            source: &source,
        };
        let cursors = (
            if empty { "second" } else { "first" },
            (!terminal).then_some("page-2"),
        );
        report
            .stage(&bus, &self.ctx, &self.cab, &stored, cursors, &lines)
            .await?;
        Ok(())
    }
    fn journal(&self, bank: bool) -> Test<String> {
        let entry = JournalEntryId::generate();
        let (debit, credit) = if bank {
            (CASH_VERSION, RECEIVABLE_VERSION)
        } else {
            (RECEIVABLE_VERSION, CASH_VERSION)
        };
        let mut fixture = JournalFixture::new(
            self.ctx.org_id.as_str(),
            self.ctx.actor_id.as_str(),
            entry.as_str(),
            DAY,
            debit,
            credit,
        );
        fixture.document = Some(self.doc.clone());
        fixture.statutory = true;
        let mut posting = fixture.posting()?;
        for entry in &mut posting.entries {
            entry.lines[usize::from(bank)].leg.hot_slots.contract_id = Some(self.contract.clone());
        }
        let mut ctx = self.ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        Ok(self.writer.with(|db| {
            let tx = db
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(invalid)?;
            let raw = journal::dispatch(
                &tx,
                &ctx,
                "ledger.post_manual_memo",
                &json!(posting),
                entry.as_str(),
                NOW,
            )?
            .ok_or_else(|| invalid("journal receipt"))?;
            tx.commit().map_err(invalid)?;
            let v: Value = serde_json::from_str(&raw).map_err(invalid)?;
            Ok(v["entryId"]
                .as_str()
                .ok_or_else(|| invalid("missing entry"))?
                .to_owned())
        })?)
    }
    fn group_count(&self) -> Test<i64> {
        Ok(self.writer.with(|db| {
            db.query_row(
                "SELECT count(*) FROM fin_posting_group WHERE org_id=?1",
                [self.ctx.org_id.as_str()],
                |r| r.get(0),
            )
            .map_err(invalid)
        })?)
    }
}

#[tokio::test]
async fn replay_and_posting_lock() -> Test {
    let f = Fixture::new()?;
    assert_eq!(
        tax::command_ability(STAGE),
        Some("sellers.report.ingest_stage")
    );
    assert_eq!(tax::query_ability(GET), Some("sellers.report.read"));
    f.stage(10001, 10000, "pending", false, false).await?;
    assert!(f.write(POST, json!({})).await.is_err());
    f.stage(10001, 10000, "end", true, true).await?;
    f.stage(10001, 10000, "paid", true, false).await?;
    assert!(f.stage(10001, 9999, "changed", true, false).await.is_err());
    let data = f.get().await?;
    assert_eq!(data["lines"].as_array().map(Vec::len), Some(1));
    assert_eq!(data["lines"][0]["netForPay"]["minor"], "10000");
    assert_eq!(data["lines"][0]["paymentStatus"], "paid");
    assert_eq!(data["reconciliationDelta"]["minor"], "1");
    assert_eq!(data["postingStatus"], "BLOCKED_DELTA_MISMATCH");
    assert!(data["diagnostic"]["problem"]["hint"].is_string());
    assert_eq!(data["diagnostic"]["retentionCode"], "FEE-8");
    assert_eq!(f.group_count()?, 0);
    f.writer.with(|db|{
        let id=data["aggregateId"].as_str().ok_or_else(||invalid("report id"))?;
        let err=db.execute("UPDATE mkt_seller_report SET posting_status='POSTED',journal_entry_id=?3 WHERE org_id=?1 AND id=?2",
            params![f.ctx.org_id.as_str(),id,JournalEntryId::generate().as_str()]).expect_err("delta check");
        assert!(err.to_string().contains("reconciliation_delta_minor = 0"));
        Ok(())
    })?;
    Ok(())
}

#[tokio::test]
async fn bank_payout() -> Test {
    let f = Fixture::new()?;
    f.stage(10000, 10000, "pending", true, false).await?;
    assert_eq!(f.write(POST, json!({})).await?["postingStatus"], "INGESTED");
    let basis = f.journal(false)?;
    assert_eq!(
        f.write(POST, json!({"journalEntryId":basis})).await?["postingStatus"],
        "POSTED"
    );
    f.stage(10000, 10000, "acknowledged", true, false).await?;
    assert!(
        f.write(PAYOUT, json!({"amount":{"minor":"10000","currency":"RUB"}}))
            .await
            .is_err()
    );
    assert_eq!(f.get().await?["payout"]["residual"]["minor"], "10000");
    let receipt = f.journal(true)?;
    let row = PrefixedUlid::generate("bnk")?;
    {
        let db = f.writer.0.lock().map_err(invalid)?;
        let org = f.ctx.org_id.as_str();
        let ids = (
            PrefixedUlid::generate("bnk")?,
            PrefixedUlid::generate("acc")?,
            PrefixedUlid::generate("imp")?,
        );
        db.execute("INSERT INTO bnk_connection(org_id,id,provider_code,proxyma_secret_ref) VALUES(?1,?2,'bank','vault:bank')",(org,ids.0.as_str()))?;
        db.execute("INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,'00000000000000000000','000000000','RUB')",(org,ids.1.as_str(),ids.0.as_str()))?;
        db.execute("INSERT INTO bnk_statement_import(org_id,id,account_id,source_sha256,period_start,period_end) VALUES(?1,?2,?3,?4,?5,?5)",params![org,ids.2.as_str(),ids.1.as_str(),"a".repeat(64),DAY])?;
        db.execute("INSERT INTO bnk_statement_tx(org_id,id,account_id,import_id,booking_date,amount_minor,currency_code,is_credit,provider_tx_id_mutable,econ_fp_sha256,occurrence_seq,dedup_slot_key,status,journal_entry_id,counterparty_name,counterparty_inn,purpose)
        VALUES(?1,?2,?3,?4,?5,10000,'RUB',1,0,?6,0,'receipt','POSTED_SETTLED',?7,'Seller','12345','Payout')",params![org,row.as_str(),ids.1.as_str(),ids.2.as_str(),DAY,"b".repeat(64),receipt])?;
    }
    let groups = f.group_count()?;
    for _ in 0..2 {
        f.write(PAYOUT, json!({"bankStatementRowId":row})).await?;
    }
    let data = f.get().await?;
    let payout = &data["payout"];
    assert_eq!(payout["expected"]["minor"], "10000");
    assert_eq!(payout["settled"]["minor"], "10000");
    assert_eq!(payout["residual"]["minor"], "0");
    assert_eq!(payout["status"], "MATCHED_ZERO_DELTA");
    assert_eq!(
        payout["evidence"],
        json!([{"bankStatementRowId":row,"journalEntryId":receipt}])
    );
    assert_eq!(f.group_count()?, groups);
    Ok(())
}
