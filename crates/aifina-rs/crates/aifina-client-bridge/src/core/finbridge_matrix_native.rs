use super::*;
use aifina_store_sqlite::standalone_db_opener::SqliteLifecycleHost;
#[path = "finbridge_matrix.rs"]
mod matrix;
pub(super) use matrix::Database;
use matrix::Result;

impl Database for SqliteLifecycleHost {
    const PG: bool = false;
    async fn execute(&self, sql: &str) -> Result<()> {
        let tx = self.begin_immediate_write().await?;
        tx.conn()?.execute_batch(sql)?;
        tx.commit()?;
        Ok(())
    }
    async fn rows(&self, sql: &str) -> Result<Vec<String>> {
        let tx = self.begin_immediate_write().await?;
        Ok(tx
            .conn()?
            .prepare(sql)?
            .query_map([], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?)
    }
    async fn snapshot(&self, table: &str) -> Result<Vec<String>> {
        let columns = self
            .rows(&format!(
                "SELECT name FROM pragma_table_info('{table}') ORDER BY cid"
            ))
            .await?;
        assert!(!columns.is_empty(), "missing {table}");
        let record = columns
            .iter()
            .map(|name| format!("quote(\"{name}\")"))
            .collect::<Vec<_>>()
            .join(",");
        self.rows(&format!(
            "SELECT json_array({record}) FROM {table} ORDER BY 1"
        ))
        .await
    }
}

#[tokio::test]
async fn signed_bus_accounting_matrix_osno() -> Result<()> {
    for case in matrix::OSNO_CASES {
        native(case).await?;
    }
    Ok(())
}

#[tokio::test]
async fn signed_bus_accounting_matrix_usn() -> Result<()> {
    native(matrix::Case::Usn).await
}

async fn native(case: matrix::Case) -> Result<()> {
    let (_dir, _, _, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    engine.host.execute(&format!("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES('{org}','{}',1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{{}}')", ctx.tenant_id)).await?;
    matrix::exercise(
        engine.host.as_ref(),
        engine.command_bus.as_ref(),
        &NativeSemanticQuery(engine.host.clone()),
        ctx,
        case,
    )
    .await
}

#[tokio::test]
async fn signed_checkpoint_and_close() -> Result<()> {
    native(matrix::Case::Checkpoint).await
}

pub(super) async fn provision(engine: &crate::core::LocalCoreEngine) -> Result<()> {
    let owner = engine.local_tenant_context(CommandReceiptId::generate())?;
    matrix::seed(
        engine.host.as_ref(),
        engine.command_bus.as_ref(),
        &owner,
        matrix::Case::Checkpoint,
        jiff::Timestamp::now().as_second(),
    )
    .await?;
    Ok(())
}
