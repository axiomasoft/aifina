//! MCP journal on the caller's routed tenant transaction.
use super::tax::transaction::Transaction;
use crate::{PgStoreError, TenantTx};
use aifina_core::TenantCtx;
use aifina_ports::QueryPage;
use aifina_store_sqlite::adapters::{
    agent_events::{self, Evidence},
    assistant_metering,
};

pub(crate) async fn lookup(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    id: &str,
) -> Result<QueryPage, PgStoreError> {
    agent_events::read(&mut Transaction(tx.conn()), ctx, id, true)
        .await
        .map_err(PgStoreError::Metadata)
}
fn db(e: sqlx::Error) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}

pub(crate) async fn append(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    now: i64,
) -> Result<String, PgStoreError> {
    let event = Evidence::current(Clone::clone).map_err(PgStoreError::Metadata)?;
    let receipt = event.receipt().map_err(PgStoreError::Metadata)?;
    let org = ctx.org_id.as_str();
    let mut db_tx = Transaction(tx.conn());
    aifina_tax::adapters::dispatch::verify_org(&mut db_tx, ctx)
        .await
        .map_err(PgStoreError::Metadata)?;
    assistant_metering::finish_report(&mut db_tx, ctx, &event)
        .await
        .map_err(PgStoreError::Metadata)?;
    sqlx::query(agent_events::EVENT)
        .bind(org)
        .bind(event.id.as_str())
        .bind(event.tool)
        .bind(now)
        .bind(event.arguments)
        .bind(event.result)
        .bind(event.metadata)
        .execute(tx.conn())
        .await
        .map_err(db)?;
    Ok(receipt)
}

#[test]
fn hitl_agent_schema_matches_installed_pg_and_snapshot_order() {
    let tables = aifina_schema_gen::agent_tables::tables();
    let names: Vec<_> = tables.iter().map(|t| t.name).collect();
    assert!(
        crate::MIGRATION_TABLE_DAG
            .windows(names.len())
            .any(|window| window == names)
    );
    for table in tables {
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table).expect("agent schema");
        assert!(crate::PG19_SDK_BASELINE_TABLES_RLS_SQL.contains(&ddl));
    }
}
