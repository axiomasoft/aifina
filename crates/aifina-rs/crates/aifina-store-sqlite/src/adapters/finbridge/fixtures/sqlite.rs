use super::{Database, Result};
use crate::standalone_db_opener::SqliteLifecycleHost;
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
