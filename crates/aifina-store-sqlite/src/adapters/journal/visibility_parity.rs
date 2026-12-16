//! SQLite half of the direction-visibility contract; the PG half runs the same golden totals.
use aifina_core::*;
use aifina_ledger::adapters::journal_queries;
use aifina_testkit::journal_visibility::{Scope, VisibilityFixture, assert_trial_balance};
use rusqlite::Connection;

#[test]
fn trial_balance_visibility_matches_the_shared_golden_totals()
-> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch(include_str!(
        "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
    ))?;
    let owner = TenantCtx {
        org_id: OrgId::generate(),
        tenant_id: TenantId::generate(),
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Human,
        session_id: SessionId::generate(),
        correlation_id: CommandReceiptId::generate(),
        policy_epoch: 1,
        staff_epoch: 1,
        active_role_id: "owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let fixture = VisibilityFixture::new(owner.org_id.as_str(), owner.actor_id.as_str())?;
    conn.execute_batch(&fixture.setup_sql())?;
    conn.execute_batch("BEGIN IMMEDIATE")?;
    for (entry, payload) in &fixture.postings {
        let mut writer = owner.clone();
        writer.correlation_id = CommandReceiptId::generate();
        super::dispatch(
            &conn,
            &writer,
            "ledger.post_manual_memo",
            payload,
            entry.as_str(),
            2000,
        )?;
    }
    let selector = journal_queries::query("fin.trial_balance", r#"{"currency":"RUB"}"#)?
        .ok_or("fin.trial_balance is not a journal view")?;
    for scope in Scope::ALL {
        let mut reader = owner.clone();
        reader.visible_direction_ids = scope.visible_direction_ids(&fixture);
        let rows = super::query(&conn, &reader, selector.clone())?;
        assert_trial_balance(scope, &rows)?;
    }
    Ok(())
}
