//! MCP journal on the caller's routed tenant transaction.
use crate::{PgStoreError, TenantTx};
use aifina_core::TenantCtx;
use aifina_ports::QueryPage;
use aifina_store_sqlite::adapters::agent_events::{self as events, Evidence};

pub(crate) async fn lookup(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    id: &str,
) -> Result<QueryPage, PgStoreError> {
    let org = ctx.org_id.as_str();
    let currency = sqlx::query_scalar(events::ORG)
        .bind(org)
        .bind(ctx.tenant_id.as_str())
        .fetch_optional(tx.conn())
        .await
        .map_err(db)?;
    let predicate = if id.starts_with("evt_") {
        "e.id=$2"
    } else {
        "(e.metadata::jsonb)->>'request'=$2"
    };
    let sql = format!("{}{predicate}", events::READ);
    let row = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .bind(org)
        .bind(id)
        .bind(ctx.session_id.as_str())
        .bind(ctx.actor_id.as_str())
        .fetch_optional(tx.conn())
        .await
        .map_err(db)?;
    events::page(currency, row).map_err(PgStoreError::Metadata)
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
    let session = ctx.session_id.as_str();
    let actor = ctx.actor_id.as_str();
    let currency = sqlx::query_scalar(events::ORG)
        .bind(org)
        .bind(ctx.tenant_id.as_str())
        .fetch_optional(tx.conn())
        .await
        .map_err(db)?;
    events::page(currency, None).map_err(PgStoreError::Metadata)?;
    sqlx::query(events::SESSION)
        .bind(org)
        .bind(session)
        .bind(actor)
        .bind(now)
        .execute(tx.conn())
        .await
        .map_err(db)?;
    sqlx::query(events::RUN)
        .bind(org)
        .bind(event.id.as_str())
        .bind(session)
        .bind(now)
        .bind(actor)
        .execute(tx.conn())
        .await
        .map_err(db)?;
    sqlx::query(events::EVENT)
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
