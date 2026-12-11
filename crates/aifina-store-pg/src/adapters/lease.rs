//! Install lease tables and widen the legacy asset master under the migration role.
use crate::PgStoreError;
use aifina_schema_gen::{DualDbDdlCompiler, lease_tables};
use sqlx::{AssertSqlSafe, PgConnection};

pub(super) async fn migrate(conn: &mut PgConnection) -> Result<(), PgStoreError> {
    let backend = |e: sqlx::Error| PgStoreError::Backend(e.to_string());
    sqlx::raw_sql("DO $$ BEGIN
      IF EXISTS(SELECT 1 FROM pg_constraint WHERE conrelid='fa_asset'::regclass
        AND conname='fa_asset_asset_class_check' AND pg_get_constraintdef(oid) NOT LIKE '%LEASE_PPA_01_03%') THEN
        ALTER TABLE fa_asset DROP CONSTRAINT fa_asset_asset_class_check,
          ADD CHECK (asset_class IN ('FIXED','INTANGIBLE','LEASE_PPA_01_03')),
          ADD UNIQUE (org_id,id,currency_code);
      END IF;
    END $$;").execute(&mut *conn).await.map_err(backend)?;
    for table in lease_tables::tables() {
        let sql = DualDbDdlCompiler::compile_pg19(&table)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .map_err(backend)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn lease_dispatch_registration() {
        use crate::adapters::tax::{command_ability, query_ability};
        for key in [
            "leases.recognize",
            "leases.accrue",
            "leases.modify",
            "leases.terminate",
        ] {
            assert_eq!(command_ability(key), Some("assets.lifecycle.post"));
        }
        assert_eq!(query_ability("leases.list"), Some("assets.card.read"));
    }
}
