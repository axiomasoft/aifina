use super::{
    metadata,
    tax::{self, transaction::Transaction},
};
use crate::engines::bank::{forecast, statement, storage, treasury_requests as requests};
use crate::standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile};
use aifina_core::{ActorId, PaymentId, PrefixedUlid, TenantCtx};
use aifina_treasury::sync_worker::{Progress, Reply, Transition};
use rusqlite::Connection;
use serde_json::{Value, json};
type Error = Box<dyn std::error::Error>;
const ORG: &str = "org_01J00000000000000000000001";
const PARTY: &str = "pty_00000000000000000000000001";
const IGK: &str = "00000000000000000001";
const DAY: &str = "2026-04-14";
const PAYER: &str = "40702810200000000001";
const PAYEE: &str = "40702810200000000014";
fn id(prefix: &str, i: u8) -> String {
    format!("{prefix}_{i:026}")
}
async fn fixture() -> Result<(tempfile::TempDir, SqliteLifecycleHost, TenantCtx), Error> {
    let dir = tempfile::tempdir()?;
    let host = SqliteLifecycleHost::open(
        dir.path().join("procurement.db"),
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for t in aifina_schema_gen::baseline_table_specs() {
        db.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(&t)?)?;
    }
    super::journal::apply_journal_migration(db)?;
    super::settlement::apply_settlement_migration(db)?;
    tax::migrate(db)?;
    db.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,'MAIN');")?;
    let ctx = seed(db, &dir).await?;
    tx.commit()?;
    Ok((dir, host, ctx))
}

#[path = "../../tests/shield_review/native.rs"]
mod native;

async fn seed(db: &Connection, dir: &tempfile::TempDir) -> Result<TenantCtx, Error> {
    let mut ctx: TenantCtx = serde_json::from_value(
        json!({"tenantId":"ten_01J00000000000000000000001","orgId":ORG,"actorId":ActorId::generate(),"actorKind":"human","sessionId":aifina_core::SessionId::generate(),"activeRoleId":"standalone_owner","policyEpoch":1,"staffEpoch":1,"correlationId":aifina_core::CommandReceiptId::generate(),"visibleDirectionIds":"*","readSensitive":true}),
    )?;
    db.execute_batch(include_str!(
        "../../../aifina-api/tests/fixtures/sibling/identities.sql"
    ))?;
    db.execute_batch(&format!("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('{}','RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING;
        INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES('{ORG}','{}',1,'Main','main',1,'/');
        INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES('{ORG}','{PARTY}',1,'COMPANY','Payee','payee','{{}}',1,0,'/');
        INSERT INTO bnk_connection(org_id,id,provider_code,expires_at_ms,proxyma_secret_ref) VALUES('{ORG}','{}','tochka',4000000000000,'{}');",id("cur",1),id("dir",1),id("pay",9),id("sec",1)))?;
    let mut map = json!({});
    for (i, account, code, amount) in [
        (1, PAYER, "51.1", 366000000),
        (2, "40702810200000000027", "55.04", 122000000),
        (3, "40702810200000000030", "51.2", 7500),
    ] {
        let bank = id("pay", i);
        let gl = id("acc", i);
        map[&bank] = json!(gl);
        db.execute("INSERT INTO bnk_account(org_id,id,connection_id,account_20,bik_9,currency_code) VALUES(?1,?2,?3,?4,'044525225','RUB')",(ORG,&bank,id("pay",9),account))?;
        db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,'RSBU','active','RUB','2026-01-01')",(ORG,&gl,code))?;
        db.execute("INSERT INTO bnk_daily_balance(org_id,id,account_id,balance_date,currency_code,opening_minor,inflow_minor,outflow_minor,closing_minor,gl_closing_minor,movement_variance_minor,variance_minor,status) VALUES(?1,?2,?3,'2026-04-13','RUB',?4,0,0,?4,?4,0,0,'RECONCILED')",(ORG,PaymentId::generate().as_str(),&bank,amount))?;
    }
    db.execute(
        "UPDATE core_organization SET settings=?2 WHERE id=?1",
        (ORG, json!({"bankLedgerAccounts":map}).to_string()),
    )?;
    let zero = json!({"minor":"0","currency":"RUB"});
    let terms = json!({"irreducibleMin":zero,"art76Frozen":zero,"fullDebitStop":false}).to_string();
    for i in [1_u8, 2, 3] {
        db.execute("INSERT INTO info_register_version(org_id,id,resource_id,valid_from,recorded_at,value_json) VALUES(?1,?2,?3,'2026-01-01',1,?4)",(ORG,id("inf",i),id("pay",i),&terms))?;
    }
    let grants = json!([{"articleId":id("art",1),"code":"BANK_FEES"},{"articleId":id("art",2),"code":"POST_EIS_PROFIT_SWEEP"}]);
    for (i, role) in [(1, "HEAD_CONTRACTOR"), (2, "SUBCONTRACTOR_SUPPLIER")] {
        let (contract, link) = (id("cnt", i), id("ext", i));
        let uuid = format!("01963a80-7c10-7000-8000-{i:012}");
        db.execute("INSERT INTO cat_contract(org_id,id,created_at,party_id,contract_number,contract_date,currency,is_active,igk_code) VALUES(?1,?2,1,?3,?2,'2026-01-01','RUB',1,?4)",(ORG,&contract,PARTY,IGK))?;
        db.execute("INSERT INTO ext_identity_link(org_id,id,external_system,entity_kind,external_id,internal_id,created_at) VALUES(?1,?2,'PROCUREMENT','contract',?3,?4,1)",(ORG,&link,&uuid,&contract))?;
        db.execute("INSERT INTO procurement_contract(org_id,id,tenant_id,external_uuid,local_contract_id,regime,mode,role,registry_number,igk_code,account_id,contract_total_minor,advance_target_minor,bid_security_minor,allowlist_jcs,effective_on,updated_at_ms,status) VALUES(?1,?2,?3,?4,?5,'275FZ','SPECIAL_55_IGK_275FZ',?6,'1',?7,?8,1220000000,366000000,122000000,?9,'2026-01-01',1,'ACTIVE_EXECUTION')",(ORG,&link,ctx.tenant_id.as_str(),uuid,contract,role,IGK,id("pay",1),grants.to_string()))?;
        db.execute("INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,?2,?2,1,'/',0,'CF_OP','DEDUCTIBLE_100')",(ORG,id("art",i)))?;
        command(
            db,
            &ctx,
            requests::MANAGE,
            json!({"id":id("lim",i),"articleId":id("art",i),"directionId":id("dir",1),"periodMonth":"2026-04","limit":{"minor":"10000","currency":"RUB"},"policy":"SIGNAL"}),
        )?;
    }
    let folder = dir.path().join(ORG).join(PARTY);
    std::fs::create_dir_all(&folder)?;
    let dest = json!({"account":PAYEE,"bic":"044525225"});
    std::fs::write(folder.join(format!("{DAY}.json")),json!({"orgId":ORG,"payeeId":PARTY,"paymentDate":DAY,"observedAtMs":1,"validUntilMs":10000,"accountBlocked":false,"redRisk":false,"npdStatus":"NOT_APPLICABLE","activeInn":"7707083893","activeBic":"044525225","owned":dest,"registered":dest}).to_string())?;
    requests::PREFLIGHT_DIR
        .scope(dir.path().into(), async {
            command(db, &ctx, requests::CREATE, payment(1, PAYEE))?;
            ctx.actor_id = ActorId::generate();
            command(db, &ctx, requests::APPROVE, json!({"id":id("pay",11)}))
        })
        .await?;
    Ok(ctx)
}
fn payment(n: u8, to: &str) -> Value {
    let amount = json!({"minor":"100","currency":"RUB"});
    let order = id("pay", 10 + n);
    let form = json!({"kind":"COMMERCIAL","orderId":order,"documentNumber":"1","documentDate":DAY,"payerAccount20":PAYER,"payeeAccount20":to,"payeeBik9":"044525225","payeeInn":"7707083893","payeeName":"Bank","amount":amount,"vatCode":"NONE","purpose":"Commission","priority58n":5});
    json!({"id":order,"limitId":id("lim",n),"payerAccountId":id("pay",1),"payeeId":PARTY,"payeeAccount":to,"plannedDay":DAY,"statutoryPriority21":5,"priorityBucket":2,"amount":amount,"earmarkedContract":id("cnt",1),"form":form})
}
fn command(
    db: &Connection,
    ctx: &TenantCtx,
    key: &str,
    v: Value,
) -> Result<String, aifina_core::ProblemDetails> {
    let mut request = ctx.clone();
    request.correlation_id = aifina_core::CommandReceiptId::generate();
    tax::command(db, &request, key, &v, PaymentId::generate().as_str(), 1000)
}
#[tokio::test]
async fn procurement_payment_fields_and_free_cash() -> Result<(), Error> {
    let (dir, host, ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let forecast = json!({"asOfDay":"2026-04-13","currency":"RUB","horizonDays":30});
    command(db, &ctx, forecast::GENERATE, forecast)?;
    let scalar = |sql| db.query_row(sql, [], |r| r.get::<_, i64>(0));
    assert_eq!(
        scalar("SELECT free_cash_b0_minor FROM trs_cash_forecast_snap")?,
        7500
    );
    let roles = db.query_row(
        "SELECT count(DISTINCT role) FROM procurement_contract WHERE igk_code=?1",
        [IGK],
        |r| r.get::<_, i64>(0),
    )?;
    assert_eq!(roles, 2);
    let (uin, purpose): (String, String) = db.query_row(
        "SELECT order_jcs->>'22',order_jcs->>'24' FROM bnk_payment_order_58n WHERE state='DRAFT'",
        [],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(
        (uin, purpose),
        (IGK.to_owned(), format!("ИГК {IGK} Commission"))
    );
    let sweep = payment(2, "40702810200000000030");
    let e = command(db, &ctx, requests::CREATE, sweep).expect_err("premature sweep");
    assert_eq!(
        (e.status, e.code.as_str()),
        (422, "aifina.treasury.earmarked_igk_violation")
    );
    assert!(e.hint.is_some());
    let refused = |v| {
        let e = command(db, &ctx, requests::CREATE, v).expect_err("shield");
        assert_eq!(
            (e.status, e.code.as_str()),
            (422, "aifina.treasury.earmarked_igk_violation")
        );
        assert!(e.hint.is_some());
    };
    for field in ["22", "24", "payerBic", "purpose"] {
        let mut bad = payment(1, PAYEE);
        bad["form"][field] = json!("ИГК 00000000000000000002 Other");
        refused(bad);
    }
    let operating = "40702810200000000030";
    let authorize = |status, profit| {
        db.execute("UPDATE procurement_contract SET status=?1,confirmed_profit_minor=?2,accepted_on=?3 WHERE org_id=?4 AND local_contract_id=?5",(status,profit,DAY,ORG,id("cnt",1)))
    };
    authorize("EIS_ACCEPTED", 99)?;
    refused(payment(2, operating));
    authorize("EIS_ACCEPTED", 100)?;
    refused(payment(2, PAYEE));
    assert_eq!(scalar("SELECT count(*) FROM trs_payment_request")?, 1);
    assert_eq!(
        scalar("SELECT sum(reserved_minor) FROM trs_bdds_limit")?,
        100
    );
    let path = dir.path().join(ORG).join(PARTY).join(format!("{DAY}.json"));
    let create = async |to: &str, i: u8| -> Result<(), Error> {
        let mut evidence: Value = serde_json::from_slice(&std::fs::read(&path)?)?;
        for key in ["owned", "registered"] {
            evidence[key]["account"] = json!(to);
        }
        std::fs::write(&path, aifina_core::canonicalize_jcs_bytes(&evidence)?)?;
        let mut input = payment(2, to);
        input["id"] = json!(id("pay", 10 + i));
        input["form"]["orderId"] = json!(id("pay", 10 + i));
        requests::PREFLIGHT_DIR
            .scope(dir.path().into(), async {
                command(db, &ctx, requests::CREATE, input)
            })
            .await?;
        Ok(())
    };
    create(operating, 2).await?;
    for (i, code) in [(3, "APPROVED_SUBCONTRACT"), (4, "TAXES_ON_CONTRACT")] {
        let grant = json!([{"articleId":id("art",2),"code":code,"recipientSpecialAccount":PAYEE,"recipientBik":"044525225"}]);
        db.execute("UPDATE procurement_contract SET allowlist_jcs=?1 WHERE org_id=?2 AND local_contract_id=?3",(aifina_core::canonicalize_jcs_string(&grant)?,ORG,id("cnt",1)))?;
        if i == 3 {
            refused(payment(2, "40702810200000000027"));
        }
        create(PAYEE, i).await?;
    }
    assert_eq!(
        scalar("SELECT count(*) FROM trs_payment_request WHERE state='DRAFT'")?,
        3
    );
    assert_eq!(scalar("SELECT count(*) FROM bnk_sync_job")?, 0);
    tx.commit()?;
    Ok(())
}
#[tokio::test]
async fn procurement_statement_holds_close() -> Result<(), Error> {
    let (_dir, host, ctx) = fixture().await?;
    let resolve = "bank.statement.resolve_shield_incident";
    assert_eq!(tax::command_ability(resolve), Some("bank.statement.post"));
    let period = json!({"start":DAY,"end":DAY});
    let batch = json!({"account20":PAYER,"period":period,"entries":[{"externalEntryId":"external-fee","status":"POSTED_SETTLED","bookingDate":DAY,"amount":{"minor":"100","currency":"RUB"},"isCredit":false,"counterpartyInn":"7707083893","counterpartyName":"Bank","purpose":"Altered purpose","occurrenceSeq":0}]});
    for n in [1, 2] {
        let tx = host.begin_immediate_write().await?;
        let db = tx.conn()?;
        if n == 1 {
            db.execute("UPDATE bnk_payment_order_58n SET state='EXPORTED_FOR_HUMAN_SIGN_IN_BANK',external_draft_id='external-fee',bank_signoff_url='https://bank.example/draft' WHERE org_id=?1",[ORG])?;
        }
        let key = format!("statement-import-{n}");
        let mut writer = Transaction(db);
        let sync =
            json!({"connectionId":id("pay",9),"account20":PAYER,"period":period}).to_string();
        storage::enqueue(&mut writer, &ctx, statement::SYNC, &sync, &key, n * 1000).await?;
        let Progress::Ready(job) =
            storage::transition(&mut writer, &ctx, Transition::Claim(key), n * 1000).await?
        else {
            return Err("missing statement reservation".into());
        };
        let reply = Reply::Statement(Box::new(serde_json::from_value(batch.clone())?));
        let complete = Transition::Complete(job, reply);
        storage::transition(&mut writer, &ctx, complete, n * 1000).await?;
        tx.commit()?;
    }
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let (count,row,purpose,incident):(i64,String,String,String)=db.query_row("SELECT count(*),t.id,t.purpose,i.reason FROM bnk_statement_tx t JOIN treasury_shield_incident i ON i.org_id=t.org_id AND i.statement_tx_id=t.id WHERE i.status='OPEN' AND i.category='IGK_EXTERNAL_VIOLATION' AND t.org_id=?1",[ORG],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    assert_eq!(
        (count, purpose.as_str(), incident.as_str()),
        (1, "Altered purpose", "PAYMENT_PURPOSE_MUTATION")
    );
    let e = statement::statement_row(&mut Transaction(db), &ctx, &row.parse::<PrefixedUlid>()?)
        .await
        .expect_err("Tier 3 admission");
    assert_eq!(e.status, 422);
    let incident_id: String = db.query_row(
        "SELECT id FROM treasury_shield_incident WHERE statement_tx_id=?1",
        [&row],
        |r| r.get(0),
    )?;
    let e=command(db,&ctx,resolve,json!({"incidentId":incident_id,"statementTxId":row,"evidenceRef":id("pay",11),"reason":"unverified correction"})).expect_err("purpose still differs");
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (
            422,
            "aifina.treasury.earmarked_igk_violation",
            "PAYMENT_PURPOSE_MUTATION"
        )
    );
    let e = metadata::dispatch(
        db,
        &ctx,
        "ledger.period.hard_close",
        &json!({"bookCode":"RSBU","periodDate":DAY,"expectedEpoch":1,"reason":"close"}),
        "close-request-0001",
        1,
        false,
    )
    .expect_err("hard close");
    assert_eq!(
        (e.status, e.detail.as_str()),
        (409, "IGK_EXTERNAL_VIOLATION")
    );
    Ok(())
}

#[tokio::test]
async fn advance_uses_receipt_cash_account_without_changing_settlement_defaults()
-> Result<(), Error> {
    use crate::engines::procurement::ProcurementTransaction;
    use aifina_ledger::{
        domain::settlement::SettlementAccountMap, ports::settlement::SettlementRepository,
    };
    let (_dir, host, ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    let defaults: SettlementAccountMap =
        serde_json::from_str(aifina_testkit::finbridge::inputs::SETTLEMENT_ACCOUNTS)?;
    for (_, book, code) in defaults.as_role_bindings() {
        db.execute("INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES(?1,?2,1,?3,?4,'active','RUB',?5)",
            (ORG, aifina_core::AccountId::generate().as_str(), code, book.as_str(), DAY))?;
    }
    let mut repo =
        super::procurement::local_repository(&tx, &ctx, 1000, "digest", "advance-receipt")?;
    repo.save_settlement_account_map(&defaults, 1000).await?;
    let mut expected = defaults.clone();
    expected.statutory_cash_code = "55.04".into();
    let scoped = repo
        .settlement_for_account(&expected.statutory_cash_code)
        .load_settlement_account_map()
        .await?;
    assert_eq!(scoped, Some(expected));
    assert_eq!(repo.load_settlement_account_map().await?, Some(defaults));
    Ok(())
}

#[tokio::test]
async fn unsigned_procurement_command_is_denied_on_the_native_writer() -> Result<(), Error> {
    let (_dir, host, ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let key = super::procurement::COMMAND;
    assert_eq!(tax::command_ability(key), Some("doc.primary.post"));
    let error = command(tx.conn()?, &ctx, key, json!({})).expect_err("signed admission required");
    assert_eq!(
        (
            error.status,
            error.code.as_str(),
            error.problem_type.as_str()
        ),
        (
            403,
            "axioma.auth.permission_denied",
            "urn:axioma:problem:auth:permission-denied"
        )
    );
    Ok(())
}
