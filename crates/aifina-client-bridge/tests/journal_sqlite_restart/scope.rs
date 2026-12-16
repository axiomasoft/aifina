//! Scope and filing/financial locks on the standalone connection.
use aifina_core::{ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId};
use aifina_ledger::adapters::queries::query;
use aifina_store_sqlite::{
    adapters::{journal, metadata::query_metadata},
    rusqlite::Connection,
};
use serde_json::{Value, json};
type Error = Box<dyn std::error::Error>;
pub(super) fn exercise(conn: &Connection, raw: &str) -> Result<(), Error> {
    let group: Value = serde_json::from_str(raw)?;
    let mut c = TenantCtx {
        org_id: OrgId::parse("org_01J00000000000000000000001")?,
        actor_id: ActorId::generate(),
        tenant_id: TenantId::generate(),
        session_id: SessionId::generate(),
        actor_kind: ActorKind::Human,
        active_role_id: "owner".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    for visible in [true, false] {
        c.read_sensitive = visible;
        for (view, filter) in [
            (
                "fin.journal_entry",
                json!({"entryId":group["identities"][0]["id"]}),
            ),
            ("fin.trial_balance", json!({"currency":"USD"})),
            ("fin.correspondence_month", json!({"currency":"USD"})),
        ] {
            let sel = query(view, &filter.to_string())?.ok_or("missing selector")?;
            let result = query_metadata(conn, &c, false, sel)?.data;
            assert_eq!(
                visible,
                !result.is_null() && result.as_array().is_none_or(|a| !a.is_empty())
            );
        }
    }
    c.read_sensitive = true;
    conn.execute_batch("BEGIN IMMEDIATE; CREATE TABLE fin_open_item(org_id TEXT,source_entry_id TEXT,orig_amount_minor INTEGER,open_amount_minor INTEGER) STRICT")?;
    aifina_store_sqlite::apply_journal_migration(conn)?;
    conn.execute(
        "INSERT INTO fin_open_item VALUES(?1,?2,951,950)",
        [
            c.org_id.as_str(),
            group["identities"][0]["id"]
                .as_str()
                .ok_or("missing original")?,
        ],
    )?;
    conn.execute_batch("COMMIT; BEGIN IMMEDIATE")?;
    let allocated = journal::dispatch(conn,&c,"ledger.red_storno",&json!({"entryId":group["identities"][0]["id"],"occurredOn":"2026-03-06","reason":"correction"}),"allocated",4_000_000_000_000)
        .err().ok_or("allocated item reversed")?;
    assert_eq!(
        allocated.code, "aifina.ledger.storno_requires_unallocation",
        "{allocated}"
    );
    conn.execute_batch("ROLLBACK")?;
    conn.execute("INSERT INTO fin_period_lock(org_id,book_code,period_id,lock_status,lock_epoch,updated_by,updated_at) VALUES(?1,'MGMT','2026-03','HARD_CLOSED',1,'close',1)",[c.org_id.as_str()])?;
    let error = conn
        .execute(
            "UPDATE fin_period_lock SET lock_status='OPEN' WHERE org_id=?1",
            [c.org_id.as_str()],
        )
        .err()
        .ok_or("unchanged epoch")?;
    assert!(error.to_string().contains("ERR_PERIOD_EPOCH"));
    let post = &group["posting"];
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let error = journal::dispatch(
        conn,
        &c,
        "ledger.post_manual_memo",
        post,
        "closed",
        4000000000000,
    )
    .err()
    .ok_or("financial period closed")?;
    assert_eq!(error.code, "aifina.ledger.period_closed");
    conn.execute_batch("ROLLBACK")?;
    conn.execute("INSERT INTO fin_tax_period_lock(org_id,tax_regime,period_id,lock_status,lock_epoch,filing_unit_id,pack_sha256,rule_snapshot_hash) VALUES(?1,'VAT','2026-Q2','DECLARATION_FILED',1,?1,?2,?2)",aifina_store_sqlite::rusqlite::params![c.org_id.as_str(),"a".repeat(64)])?;
    let mut filed = post.clone();
    filed["occurredOn"] = json!("2026-04-06");
    filed["vatPeriod"] = json!("2026-Q2");
    filed["vatSheetKind"] = json!("main");
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let error = journal::dispatch(
        conn,
        &c,
        "ledger.post_manual_memo",
        &filed,
        "filed",
        4000000000000,
    )
    .err()
    .ok_or("main sheet filed")?;
    assert_eq!(error.code, "aifina.ledger.period_closed");
    conn.execute_batch("ROLLBACK")?;
    filed["vatSheetKind"] = json!("additional_sheet");
    conn.execute_batch("BEGIN IMMEDIATE")?;
    journal::dispatch(
        conn,
        &c,
        "ledger.post_manual_memo",
        &filed,
        "corrected-sheet",
        4_000_000_000_000,
    )?;
    conn.execute_batch("COMMIT")?;
    conn.execute("UPDATE fin_period_lock SET lock_status='BFO_APPROVED_SEALED',lock_epoch=lock_epoch+1 WHERE org_id=?1 AND book_code='MGMT' AND period_id='2026-03'",[c.org_id.as_str()])?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    let denied = journal::dispatch(
        conn,
        &c,
        "ledger.post_manual_memo",
        post,
        "bfo",
        4_000_000_000_000,
    )
    .err()
    .ok_or("sealed BFO period reopened")?;
    assert_eq!(denied.code, "aifina.ledger.period_closed");
    conn.execute_batch("ROLLBACK")?;
    Ok(())
}
