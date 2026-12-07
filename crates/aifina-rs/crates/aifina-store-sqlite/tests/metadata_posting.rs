//! Fault between late allocation and sealing on the real SQLite repository.
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, DocumentId, OrgId, SessionId, TenantCtx, TenantId,
};
use aifina_store_sqlite::{
    adapters::metadata::dispatch,
    rusqlite::{Connection, TransactionBehavior},
};
use serde_json::{Value, json};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn run(c: &mut Connection, ctx: &mut TenantCtx, key: &str, v: &Value) -> Result<()> {
    ctx.correlation_id = CommandReceiptId::generate();
    let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
    dispatch(&tx, ctx, key, v, ctx.correlation_id.as_str(), 100, false)?;
    tx.commit()?;
    Ok(())
}
#[test]
fn failed_movement_flush_rolls_back_both_series_and_all_slots() -> Result<()> {
    let mut c = Connection::open_in_memory()?;
    c.execute_batch("PRAGMA foreign_keys=ON;")?;
    c.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    c.execute_batch("CREATE TABLE _aifina_authority_state(id INTEGER PRIMARY KEY,active_lineage_id TEXT NOT NULL) STRICT;
        INSERT INTO _aifina_authority_state VALUES(1,'NODE_A');
        CREATE TABLE sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;")?;
    let mut ctx = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "owner".into(),
        staff_epoch: 1,
        policy_epoch: 1,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        correlation_id: CommandReceiptId::generate(),
    };
    let dir = "dir_01J00000000000000000000011";
    let doc = DocumentId::generate();
    run(
        &mut c,
        &mut ctx,
        "register.period.open",
        &json!({"date":"2026-03-01"}),
    )?;
    run(
        &mut c,
        &mut ctx,
        "doc.draft.create",
        &json!({"docId":doc,"directionId":dir,"currency":"USD","docType":"REGISTER_MOVEMENT","economicDate":"2026-03-15"}),
    )?;
    run(
        &mut c,
        &mut ctx,
        "doc.draft.patch_lines",
        &json!({"docId":doc,"expectedDraftRevision":0,"updatedLines":[],"removedLineIds":[],"addedLines":[{
        "id":"lin_01J00000000000000000000012","lineNo":1,"quantity":"12300000","amount":{"minor":"10","currency":"USD"},"tax":{"minor":"0","currency":"USD"},
        "resource":{"scopeKind":"STOCK_SKU","warehouseId":"whs_01J00000000000000000000011","itemVariantId":"sku_01J00000000000000000000011"}}]}),
    )?;
    c.execute_batch("CREATE TRIGGER reject_flush BEFORE INSERT ON accum_generic_movement BEGIN SELECT RAISE(ABORT,'injected flush failure'); END;")?;
    let payload = json!({"docId":doc,"expectedDraftRevision":1});
    let failure = run(&mut c, &mut ctx, "doc.register.post", &payload)
        .err()
        .ok_or("movement trigger must abort posting")?;
    assert!(
        failure.to_string().contains("injected flush failure"),
        "{failure}"
    );
    let totals = |c: &Connection| -> Result<(i64, i64, i64, i64, i64)> {
        Ok(c.query_row("SELECT (SELECT count(*) FROM doc_number_sequence),(SELECT count(*) FROM sys_doc_sequence),(SELECT count(*) FROM accum_generic_movement),(SELECT count(*) FROM inv_availability_slot),(SELECT count(*) FROM sync_outbox)",[],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?)
    };
    assert_eq!(totals(&c)?, (0, 0, 0, 0, 3));
    let state: Option<String> = c.query_row(
        "SELECT number FROM doc_header WHERE status='DRAFT'",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(state, None);
    c.execute_batch("DROP TRIGGER reject_flush;")?;
    run(&mut c, &mut ctx, "doc.register.post", &payload)?;
    assert_eq!(totals(&c)?, (1, 1, 1, 16, 4));
    let number: String = c.query_row("SELECT number FROM doc_header", [], |r| r.get(0))?;
    assert_eq!(number, "REGISTER_MOVEMENT-2026-NODE_A-000001");
    Ok(())
}
