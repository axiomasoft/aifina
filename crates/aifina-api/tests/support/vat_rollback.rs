use super::vat_http::http_cmd;
use aifina_core::OrgId;
use aifina_store_pg::PgPool;
use aifina_testkit::vat_scenario::rollback;
use axum::Router;
use sqlx::AssertSqlSafe;
use std::collections::BTreeMap;

pub(super) async fn verify(
    admin: &PgPool,
    app: &Router,
    org: &OrgId,
    unit: &str,
) -> Result<(), String> {
    let request = rollback::purchase(unit);
    rollback::verify(
        async || http_cmd(app, "chief-sess", request.clone()).await,
        async || {
            let mut snapshot = BTreeMap::new();
            for (table, sql) in rollback::evidence_queries(true) {
                let rows = sqlx::query_scalar::<_, String>(AssertSqlSafe(sql))
                    .bind(org.as_str()).bind(rollback::DOCUMENT).bind(&request.idempotency).bind(unit)
                    .fetch_all(admin).await.map_err(|e| format!("{table}: {e}"))?;
                snapshot.insert(table, rows);
            }
            Ok(snapshot)
        },
        async || {
            // TX1 persists its key. A proven TX2 rollback must release it immediately.
            let released: bool = sqlx::query_scalar("SELECT status='IN_PROGRESS' AND lease_until_epoch_secs=0 AND status_code IS NULL AND result_json IS NULL FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2")
                .bind(org.as_str()).bind(&request.idempotency).fetch_one(admin).await.map_err(|e| e.to_string())?;
            assert!(released);
            sqlx::query("DROP TRIGGER trg_test_ru_vat_inject_fail ON ru_vat_purchase_book")
                .execute(admin).await.map_err(|e| e.to_string())?;
            Ok(())
        },
        r#"500 {"category":"infra_failure","code":"aifina.tax.storage_error""#,
    ).await
}
