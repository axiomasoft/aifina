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
            "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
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
            operational_unit_id: None,
            scope_attrs: Default::default(),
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
        self.journal_amount(bank, 10_000)
    }
    fn journal_amount(&self, bank: bool, minor: i64) -> Test<String> {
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
        fixture.amount = minor;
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
    delivery::rejected(f.write(POST, json!({})).await, 400)?;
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
    assert_eq!(
        f.write(POST, json!({})).await?["postingStatus"],
        "BLOCKED_DELTA_MISMATCH"
    );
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
    let row = delivery::statement(&f, &receipt, 10000, "12345")?;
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

#[tokio::test]
async fn z225_final_page_conflict_and_unlinked_return_guard() -> Test {
    let f = Fixture::new()?;
    let date = BusinessDate::parse(DAY)?;
    let period = DateRange::new(date, date)?;
    let money = |n| WireMoney::new(n, CurrencyCode::RUB);
    let report = Report {
        default_segment: None,
        id: "report".into(),
        dates: period,
        controls: Controls {
            for_pay: money(65_000),
            bank_payout: money(65_000),
        },
    };
    let sale_fp = fingerprint(&f.ctx.org_id, "profile", &["sale-1"])?;
    let ret_fp = fingerprint(&f.ctx.org_id, "profile", &["ret-1"])?;
    let comm_fp = fingerprint(&f.ctx.org_id, "profile", &["comm-1"])?;
    let svc_fp = fingerprint(&f.ctx.org_id, "profile", &["svc-1"])?;
    let stage_lines = |lines: Vec<ReportLine>,
                       identities: Vec<Vec<String>>,
                       prev: Option<&str>,
                       next: Option<&str>| {
        let f_ref = &f;
        let report_ref = &report;
        let prev = prev.map(str::to_owned);
        let next = next.map(str::to_owned);
        async move {
            let bytes = canonicalize_jcs_bytes(&(&lines, &identities)).map_err(invalid)?;
            let stored = retain_source(
                &f_ref.cas,
                &f_ref.ctx.org_id,
                &bytes,
                "application/json",
                jiff::Timestamp::from_millisecond(NOW).map_err(invalid)?,
            )
            .await?;
            let source = SourcePage {
                custody_sha256: stored.sha256_hex.clone(),
                document_id: f_ref.doc.clone(),
                period,
                payout_due_on: date,
                identities,
                previous_next_cursor: prev.clone(),
                retention_code: None,
            };
            let bus = SourcePageBus {
                writer: &f_ref.writer,
                custody: &f_ref.cas,
                signer: &f_ref.key,
                source: &source,
            };
            report_ref
                .stage(
                    &bus,
                    &f_ref.ctx,
                    &f_ref.cab,
                    &stored,
                    (prev.as_deref().unwrap_or("p1"), next.as_deref()),
                    &lines,
                )
                .await
        }
    };

    let sale: ReportLine = serde_json::from_value(json!({
        "fingerprint": sale_fp, "operation": "SALE", "buyerSegment": "B2C_KVO26",
        "qtyMicro": "1000000", "netForPay": money(100_000)
    }))?;
    // Stage sale first so RETURN references the real persisted origin_line_id (FK).
    stage_lines(vec![sale], vec![vec!["sale-1".into()]], None, Some("p1b")).await?;
    let sale_origin_id = f.get().await?["lines"][0]["id"]
        .as_str()
        .ok_or_else(|| invalid("missing sale line id"))?
        .to_owned();
    let ret: ReportLine = serde_json::from_value(json!({
        "fingerprint": ret_fp, "operation": "RETURN", "buyerSegment": "B2C_KVO26",
        "qtyMicro": "1000000", "netForPay": money(-20_000),
        "saleEconomicDate": DAY, "vatRateCode": "VAT_20", "taxRegimeAtSale": "OSNO",
        "originLineId": sale_origin_id
    }))?;
    let comm: ReportLine = serde_json::from_value(json!({
        "fingerprint": comm_fp, "operation": "COMMISSION", "buyerSegment": "B2C_KVO26",
        "qtyMicro": "0", "netForPay": money(-10_000)
    }))?;
    // Page 1b interrupted before services (-5000): delta is -5000.
    stage_lines(
        vec![ret, comm],
        vec![vec!["ret-1".into()], vec!["comm-1".into()]],
        Some("p1b"),
        Some("p2"),
    )
    .await?;
    let mid = f.get().await?;
    assert_eq!(mid["reconciliationDelta"]["minor"], "-5000");
    assert_eq!(mid["calculatedLinesNet"]["minor"], "70000");
    delivery::rejected(f.write(POST, json!({})).await, 400)?;

    // Add services (-5000) WITHOUT terminal page flag: delta is 0, posting MUST still fail.
    let svc: ReportLine = serde_json::from_value(json!({
        "fingerprint": svc_fp, "operation": "LOGISTICS", "buyerSegment": "B2C_KVO26",
        "qtyMicro": "0", "netForPay": money(-5_000)
    }))?;
    stage_lines(
        vec![svc.clone()],
        vec![vec!["svc-1".into()]],
        Some("p2"),
        Some("p3"),
    )
    .await?;
    let zero_incomplete = f.get().await?;
    assert_eq!(zero_incomplete["reconciliationDelta"]["minor"], "0");
    delivery::rejected(f.write(POST, json!({})).await, 400)?;

    // Replay identical services (-5000) and confirm terminal page -> 4 unique lines.
    stage_lines(vec![svc], vec![vec!["svc-1".into()]], Some("p3"), None).await?;
    assert_eq!(f.get().await?["lines"].as_array().map(Vec::len), Some(4));

    // Conflicting -5001 under same line key must return 409 and preserve -5000.
    let svc_conflict: ReportLine = serde_json::from_value(json!({
        "fingerprint": svc_fp, "operation": "LOGISTICS", "buyerSegment": "B2C_KVO26",
        "qtyMicro": "0", "netForPay": money(-5_001)
    }))?;
    let conflict = stage_lines(
        vec![svc_conflict],
        vec![vec!["svc-1".into()]],
        Some("p3"),
        None,
    )
    .await
    .expect_err("conflicting line must be rejected");
    assert_eq!(conflict.status, 409);
    let after_conflict = f.get().await?;
    assert_eq!(after_conflict["reconciliationDelta"]["minor"], "0");
    assert_eq!(after_conflict["lines"].as_array().map(Vec::len), Some(4));

    // Complete & balanced report posts with a single journal group.
    let basis = f.journal_amount(false, 65_000)?;
    assert_eq!(
        f.write(POST, json!({"journalEntryId": basis})).await?["postingStatus"],
        "POSTED"
    );
    assert_eq!(f.group_count()?, 1);

    // L59-B3: Separate report containing RETURN without origin_line_id (with origin_missing_reason)
    // is allowed in staging for review, but posting MUST be refused until linked.
    let f2 = Fixture::new()?;
    let ret2_fp = fingerprint(&f2.ctx.org_id, "profile", &["ret-unlinked"])?;
    let unlinked_ret: ReportLine = serde_json::from_value(json!({
        "fingerprint": ret2_fp, "operation": "RETURN", "buyerSegment": "B2C_KVO26",
        "qtyMicro": "1000000", "netForPay": money(-20_000),
        "saleEconomicDate": DAY, "vatRateCode": "VAT_20", "taxRegimeAtSale": "OSNO",
        "originMissingReason": "source invoice pending lookup"
    }))?;
    let r2 = Report {
        default_segment: None,
        id: "report".into(),
        dates: period,
        controls: Controls {
            for_pay: money(-20_000),
            bank_payout: money(-20_000),
        },
    };
    let bytes2 =
        canonicalize_jcs_bytes(&(&vec![unlinked_ret.clone()], &vec![vec!["ret-unlinked"]]))?;
    let stored2 = retain_source(
        &f2.cas,
        &f2.ctx.org_id,
        &bytes2,
        "application/json",
        jiff::Timestamp::from_millisecond(NOW)?,
    )
    .await?;
    let source2 = SourcePage {
        custody_sha256: stored2.sha256_hex.clone(),
        document_id: f2.doc.clone(),
        period,
        payout_due_on: date,
        identities: vec![vec!["ret-unlinked".into()]],
        previous_next_cursor: None,
        retention_code: None,
    };
    let bus2 = SourcePageBus {
        writer: &f2.writer,
        custody: &f2.cas,
        signer: &f2.key,
        source: &source2,
    };
    r2.stage(
        &bus2,
        &f2.ctx,
        &f2.cab,
        &stored2,
        ("p1", None),
        &[unlinked_ret],
    )
    .await?;
    let blocked_ret = f2
        .write(POST, json!({}))
        .await
        .expect_err("unlinked return must block posting");
    assert_eq!(blocked_ret.status, 422);
    assert!(blocked_ret.detail.contains("origin_line_id"));
    assert_eq!(f2.group_count()?, 0);
    Ok(())
}

#[tokio::test]
async fn z226_in_transit_overdue_split_receipt_replay_and_overpayment() -> Test {
    // Expected payout 65000 kop.; DAY is 2026-03-06 (Friday), plain Mon-Fri calendar:
    // +5 banking days = 2026-03-13 (InTransit), +6 banking days = 2026-03-16 (Alert OVERDUE).
    let f = Fixture::new()?;
    f.stage(65_000, 65_000, "pending", true, false).await?;
    let basis = f.journal_amount(false, 65_000)?;
    f.writer.0.lock().map_err(invalid)?.execute(
        "UPDATE mkt_seller_report SET bank_payout_minor=65000 WHERE org_id=?1",
        [f.ctx.org_id.as_str()],
    )?;
    assert_eq!(
        f.write(POST, json!({"journalEntryId":basis})).await?["postingStatus"],
        "POSTED"
    );

    let r1 = f.journal_amount(true, 60_000)?;
    let row1 = delivery::statement(&f, &r1, 60_000, "12345")?;
    f.write(PAYOUT, json!({"bankStatementRowId":row1})).await?;
    let query_at = |f: &Fixture, day: &str, key: &str, filters: &Value| -> Test<Value> {
        let ts = format!("{day}T00:00:00Z")
            .parse::<jiff::Timestamp>()?
            .as_millisecond();
        Ok(f.writer
            .with(|db| tax::query(db, &f.ctx, key, filters, ts))?
            .data)
    };
    let get_day5 = query_at(&f, "2026-03-13", GET, &f.filter())?;
    assert_eq!(get_day5["payout"]["status"], "PARTIAL_PAYOUT_IN_TRANSIT");
    assert_eq!(get_day5["payout"]["residual"]["minor"], "5000");
    assert_eq!(get_day5["notifications"].as_array().map(Vec::len), Some(0));
    let list_day5 = query_at(&f, "2026-03-13", LIST, &json!({}))?;
    assert_eq!(
        list_day5["items"][0]["payoutStatus"],
        "PARTIAL_PAYOUT_IN_TRANSIT"
    );

    let day6_ms = "2026-03-16T00:00:00Z"
        .parse::<jiff::Timestamp>()?
        .as_millisecond();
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
            day6_ms,
        )?;
        tx.commit().map_err(invalid)
    })?;
    let get_day6 = query_at(&f, "2026-03-16", GET, &f.filter())?;
    assert_eq!(get_day6["payout"]["status"], "DISCREPANCY_ALERT");
    assert_eq!(get_day6["payout"]["residual"]["minor"], "5000");
    assert_eq!(get_day6["notifications"][0]["reason"], "OVERDUE");
    let list_day6 = query_at(&f, "2026-03-16", LIST, &json!({}))?;
    assert_eq!(list_day6["items"][0]["payoutStatus"], "DISCREPANCY_ALERT");

    // Settle remaining 5000 kop. as a second bank row, then replay (lost response).
    let r2 = f.journal_amount(true, 5_000)?;
    let row2 = delivery::statement(&f, &r2, 5_000, "12345")?;
    let groups_before = f.group_count()?;
    for _ in 0..2 {
        f.write(PAYOUT, json!({"bankStatementRowId":row2})).await?;
    }
    assert_eq!(f.group_count()?, groups_before);
    let settled = f.get().await?;
    assert_eq!(settled["payout"]["status"], "MATCHED_ZERO_DELTA");
    assert_eq!(settled["payout"]["settled"]["minor"], "65000");
    assert_eq!(settled["payout"]["residual"]["minor"], "0");
    assert_eq!(
        settled["payout"]["evidence"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(
        query_at(&f, "2026-03-16", LIST, &json!({}))?["items"][0]["payoutStatus"],
        "MATCHED_ZERO_DELTA"
    );

    // Separate copy: immediate overpayment 65001 kop. -> DISCREPANCY_ALERT (-1) on both GET and LIST.
    let f_over = Fixture::new()?;
    f_over.stage(65_000, 65_000, "pending", true, false).await?;
    let basis_over = f_over.journal_amount(false, 65_000)?;
    f_over.writer.0.lock().map_err(invalid)?.execute(
        "UPDATE mkt_seller_report SET bank_payout_minor=65000 WHERE org_id=?1",
        [f_over.ctx.org_id.as_str()],
    )?;
    f_over
        .write(POST, json!({"journalEntryId":basis_over}))
        .await?;
    let r_over = f_over.journal_amount(true, 65_001)?;
    let row_over = delivery::statement(&f_over, &r_over, 65_001, "12345")?;
    f_over
        .write(PAYOUT, json!({"bankStatementRowId":row_over}))
        .await?;
    let over_get = query_at(&f_over, DAY, GET, &f_over.filter())?;
    assert_eq!(over_get["payout"]["status"], "DISCREPANCY_ALERT");
    assert_eq!(over_get["payout"]["residual"]["minor"], "-1");
    assert_eq!(over_get["reconciliationDelta"]["minor"], "0");
    assert_eq!(over_get["calculatedLinesNet"]["minor"], "65000");
    assert_eq!(over_get["notifications"][0]["reason"], "OVERPAYMENT");
    let over_list = query_at(&f_over, DAY, LIST, &json!({}))?;
    assert_eq!(over_list["items"][0]["payoutStatus"], "DISCREPANCY_ALERT");
    Ok(())
}

#[path = "../../../tests/seller_reports/delivery.rs"]
mod delivery;
