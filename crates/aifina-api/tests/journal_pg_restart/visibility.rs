//! PG half of the direction-visibility contract; the SQLite half asserts the same golden totals.
use super::{command, guards, query};
use aifina_core::TenantCtx;
use aifina_store_pg::{PgPool, PgSemanticQuery};
use aifina_testkit::{
    document_scenario::Call,
    journal_visibility::{Scope, VisibilityFixture, assert_trial_balance},
};
use serde_json::json;
use sqlx::AssertSqlSafe;

pub(super) async fn exercise(
    admin: &PgPool,
    bus: &crate::pg_session::SessionBus,
    reads: &PgSemanticQuery,
    c: &TenantCtx,
) -> Result<(), String> {
    let fixture = VisibilityFixture::new(c.org_id.as_str(), c.actor_id.as_str())
        .map_err(|e| e.to_string())?;
    let mut setup = guards::begin(admin, c).await.map_err(|e| e.to_string())?;
    sqlx::raw_sql(AssertSqlSafe(fixture.setup_sql()))
        .execute(setup.conn())
        .await
        .map_err(|e| e.to_string())?;
    setup.commit().await.map_err(|e| e.to_string())?;
    for (entry, payload) in &fixture.postings {
        command(
            bus,
            c,
            Call::new("ledger.post_manual_memo", entry.as_str(), payload.clone()),
        )
        .await?;
    }
    for scope in Scope::ALL {
        let mut reader = c.clone();
        reader.visible_direction_ids = scope.visible_direction_ids(&fixture);
        let rows = query(
            reads,
            &reader,
            "fin.trial_balance",
            json!({"currency":"RUB"}),
        )
        .await?;
        assert_trial_balance(scope, &rows)?;
    }
    Ok(())
}
