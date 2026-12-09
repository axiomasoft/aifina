//! Studio product checks run on the command's admitted TenantTx connection.
use super::db;
use aifina_core::{ProblemDetails, TenantCtx};
use aifina_store_sqlite::adapters::metadata::studio_revision as shared;
use aifina_studio::application::overlay_sandbox::{ActiveRevision, RevisionCommand};
use serde_json::Value;

pub(crate) async fn change(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    v: &Value,
    sandbox: bool,
) -> Result<ActiveRevision, ProblemDetails> {
    shared::authorize_write(ctx, sandbox, false)?;
    let cmd = RevisionCommand::parse(key, v, sandbox)?;
    use sqlx::Row;
    let row=sqlx::query("EXPLAIN (FORMAT JSON) SELECT id FROM cst_record WHERE org_id=$1 AND is_sandbox=$2 AND entity_key=$3")
        .bind(ctx.org_id.as_str()).bind(sandbox).bind(&cmd.module_key).fetch_one(&mut *conn).await.map_err(db)?;
    let plan: Value =
        serde_json::from_slice(row.try_get_raw(0).map_err(db)?.as_bytes().map_err(db)?)
            .map_err(super::invalid)?;
    fn indexed(node: &Value) -> bool {
        node["Index Cond"]
            .as_str()
            .is_some_and(|s| s.trim_start_matches('(').starts_with("org_id ="))
            || node["Plans"]
                .as_array()
                .is_some_and(|v| v.iter().any(indexed))
    }
    shared::change(
        &mut crate::adapters::tax::transaction::Transaction(conn),
        ctx,
        sandbox,
        &cmd,
        indexed(&plan[0]["Plan"]),
    )
    .await
}

#[cfg(test)]
mod tests {
    #[test]
    fn studio_publish_pg_scope_and_queue() {
        let sql = include_str!(
            "../../../../../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"
        );
        for table in [
            "studio_schema_revision",
            "studio_schema_head",
            "studio_index_job",
        ] {
            assert!(sql.contains(&format!("CREATE POLICY studio_branch ON public.{table} AS RESTRICTIVE FOR ALL TO axioma_app USING (is_sandbox = (SELECT axioma.is_sandbox()))")));
            assert!(sql.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
            )));
        }
        assert!(super::shared::QUEUE.contains("org_id,is_sandbox,entity_key,field_key"));
    }
}
