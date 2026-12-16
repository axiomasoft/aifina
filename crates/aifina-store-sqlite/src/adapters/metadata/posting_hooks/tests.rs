//! Exercise the real metadata posting command, savepoint, ledger writer and outbox.
use crate::adapters::metadata::dispatch;
use aifina_core::*;
use aifina_testkit::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
use aifina_testkit::posting_guest;
use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::{Value, json};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[test]
fn posting_hook_atomic_command() -> Result<()> {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys=ON")?;
    conn.execute_batch(include_str!(
        "../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    conn.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,'NODE_A');
        CREATE TABLE sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;")?;
    let ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        active_role_id: "owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    conn.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','US','USD','LEGAL_ENTITY',1,'ACTIVE','{}')",params![ctx.org_id.as_str(),ctx.tenant_id.as_str()])?;
    conn.execute_batch(&cash_and_receivable_accounts(ctx.org_id.as_str(), "USD"))?;
    let doc = DocumentId::generate();
    let run = |conn: &mut Connection, key: &str, v: Value| -> Result<()> {
        let mut ctx = ctx.clone();
        ctx.correlation_id = CommandReceiptId::generate();
        // A preempted guest can exhaust its wall-clock epoch. Retry only that
        // transient failure in a fresh transaction with the same command key.
        let mut retries = 2;
        loop {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            match dispatch(&tx, &ctx, key, &v, ctx.correlation_id.as_str(), 2000, false) {
                Err(e)
                    if retries > 0
                        && e.retryable
                        && e.status == 503
                        && e.problem_type == "urn:axioma:problem:wasm:epoch-timeout" =>
                {
                    tx.rollback()?;
                    retries -= 1;
                }
                result => {
                    result?;
                    tx.commit()?;
                    break;
                }
            }
        }
        Ok(())
    };
    run(
        &mut conn,
        "register.period.open",
        json!({"date":"2026-03-01"}),
    )?;
    run(
        &mut conn,
        "doc.draft.create",
        json!({"docId":doc,"directionId":"dir_01J00000000000000000000011","currency":"USD","docType":"REGISTER_AND_JOURNAL","economicDate":"2026-03-15"}),
    )?;
    run(
        &mut conn,
        "doc.draft.patch_lines",
        json!({"docId":doc,"expectedDraftRevision":0,"updatedLines":[],"removedLineIds":[],"addedLines":[{
      "id":"lin_01J00000000000000000000012","lineNo":1,"quantity":"10000000","amount":{"minor":"43","currency":"USD"},"tax":{"minor":"0","currency":"USD"},
      "resource":{"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000011","itemVariantId":"sku_01J00000000000000000000011"}}]}),
    )?;
    let entry = JournalEntryId::generate();
    let mut f = JournalFixture::new(
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        entry.as_str(),
        "2026-03-15",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    f.amount = 43;
    f.currency = "USD";
    f.statutory = true;
    f.document = Some(doc.clone());
    let payload = json!({"docId":doc,"expectedDraftRevision":1,"journal":f.posting()?});
    let ext = ExtensionId::generate();
    let manifest = |required| -> Result<String> {
        let wasm = posting_guest::guest(required, "USD")?;
        Ok(canonicalize_jcs_string(
            &json!({"postingHook":{"priority":1,"componentHex":hex::encode(wasm)}}),
        )?)
    };
    conn.execute(
        "INSERT INTO ext_plugin VALUES(?1,1,'demo','1','1',?2,'ACTIVE','third_party_wasm',FALSE)",
        params![ext.as_str(), manifest(44)?],
    )?;
    conn.execute(
        "INSERT INTO ext_plugin_org VALUES(?1,?2,1,'demo',TRUE,NULL,NULL)",
        params![ext.as_str(), ctx.org_id.as_str()],
    )?;
    let state = |conn: &Connection| -> rusqlite::Result<(i64, i64, String)> {
        conn.query_row("SELECT (SELECT COUNT(*) FROM fin_journal_line),(SELECT COUNT(*) FROM sync_outbox),status FROM doc_header",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))
    };
    let rejected =
        run(&mut conn, "doc.primary.post", payload.clone()).expect_err("guest must reject 43");
    assert!(rejected.to_string().contains("posting-error"), "{rejected}");
    assert_eq!(state(&conn)?, (0, 3, "DRAFT".into()));
    conn.execute("UPDATE ext_plugin SET manifest=?1", [manifest(43)?])?;
    run(&mut conn, "doc.primary.post", payload)?;
    assert_eq!(state(&conn)?, (8, 4, "POSTED".into()));
    let lines=conn.prepare("SELECT side,account_version_id,amount_minor,currency FROM fin_journal_line WHERE book_code='RSBU' ORDER BY line_no")?.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,i64>(2)?,r.get::<_,String>(3)?)))?.collect::<rusqlite::Result<Vec<_>>>()?;
    let leg =
        |side: &str, account: &str, n| (side.to_owned(), account.to_owned(), n, "USD".to_owned());
    assert_eq!(
        lines,
        [
            leg("debit", CASH_VERSION, 43),
            leg("credit", RECEIVABLE_VERSION, 43),
            leg("debit", CASH_VERSION, 17),
            leg("credit", RECEIVABLE_VERSION, 17)
        ]
    );
    Ok(())
}
