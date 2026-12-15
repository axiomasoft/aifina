use super::with_encrypted_conn;
use aifina_core::OrgId;
use aifina_store_sqlite::rusqlite::types::Value;
use aifina_testkit::vat_scenario::rollback;
use std::{collections::BTreeMap, path::Path};

pub(super) async fn verify(
    path: &Path,
    org: &OrgId,
    unit: &str,
    key: &str,
    write: impl AsyncFn() -> Result<(String, bool), String>,
) -> Result<(), String> {
    rollback::verify(
        write,
        async || {
            with_encrypted_conn(path, |conn| {
                let mut snapshot = BTreeMap::new();
                for (table, sql) in rollback::evidence_queries(false) {
                    let mut stmt = conn.prepare(&sql).map_err(|e| format!("{table}: {e}"))?;
                    let columns = stmt.column_count();
                    let rows = stmt
                        .query_map([org.as_str(), rollback::DOCUMENT, key, unit], |row| {
                            (0..columns)
                                .map(|i| row.get::<_, Value>(i))
                                .collect::<Result<Vec<_>, _>>()
                        })
                        .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
                        .map_err(|e| format!("{table}: {e}"))?;
                    snapshot.insert(table, rows);
                }
                Ok(snapshot)
            })
        },
        async || {
            with_encrypted_conn(path, |conn| {
                conn.execute_batch("DROP TRIGGER trg_test_ru_vat_inject_fail")
                    .map_err(|e| e.to_string())
            })
        },
        "[500] aifina.tax.storage_error: Internal server error",
    )
    .await
}
