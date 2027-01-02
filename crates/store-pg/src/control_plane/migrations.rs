//! Control Plane (`aifina_cp`) 11-table + 2-view + CAS function migration runner.

use sqlx::{AssertSqlSafe, PgPool};

use crate::pool_factory::PgStoreError;
use crate::{
    CONTROL_PLANE_DDL_SQL, CONTROL_PLANE_P23_DDL_SQL, CONTROL_PLANE_P26_CREDITS_DDL_SQL,
    CONTROL_PLANE_P26_LICENSING_DDL_SQL, CONTROL_PLANE_P27_PARTNERS_DDL_SQL,
    DATA_PLANE_P26_CREDITS_DDL_SQL, DATA_PLANE_P26_LICENSING_DDL_SQL,
    DATA_PLANE_P27_PARTNER_TX2_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
};

/// Applies the normative 11-table `aifina_cp` schema (`DDL 01 §1.1`) and P2.3/P2.6
/// extensions via a direct administrative/migrator pool.
pub async fn apply_control_plane_migrations(admin_pool: &PgPool) -> Result<(), PgStoreError> {
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(format!("aifina_cp migration failed: {e}")))?;
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_P23_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(format!("aifina_cp p2.3 migration failed: {e}")))?;
    sqlx::raw_sql(AssertSqlSafe(
        CONTROL_PLANE_P26_LICENSING_DDL_SQL.to_owned(),
    ))
    .execute(admin_pool)
    .await
    .map_err(|e| PgStoreError::Backend(format!("aifina_cp p2.6 migration failed: {e}")))?;
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_P26_CREDITS_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| {
            PgStoreError::Backend(format!("aifina_cp p2.6 credits migration failed: {e}"))
        })?;
    sqlx::raw_sql(AssertSqlSafe(CONTROL_PLANE_P27_PARTNERS_DDL_SQL.to_owned()))
        .execute(admin_pool)
        .await
        .map_err(|e| {
            PgStoreError::Backend(format!("aifina_cp p2.7 partners migration failed: {e}"))
        })?;
    let mut registry = aifina_schema_gen::sibling_replay::replay_schema(true)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    registry.push_str(&crate::adapters::schema_upgrade::rename_prefixed_column(
        "aifina_cp.auth_jti_seen",
        "sibling_policy_epoch",
    ));
    sqlx::raw_sql(AssertSqlSafe(registry))
        .execute(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    sqlx::query("SELECT aifina_cp.cp_enforce_21_table_grant_matrix()")
        .execute(admin_pool)
        .await
        .map_err(|e| {
            PgStoreError::Backend(format!("aifina_cp 21-table grant matrix failed: {e}"))
        })?;
    sqlx::raw_sql(include_str!("../../sql/0007_cp_bff_session.sql"))
        .execute(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(format!("BFF session migration failed: {e}")))?;
    Ok(())
}

/// Ordered register manifest shared by installation and offline DDL checks.
pub(crate) fn data_plane_registers() -> impl Iterator<Item = aifina_schema_gen::TableSpec> {
    aifina_schema_gen::migration_tables::tables()
        .into_iter()
        .chain(aifina_schema_gen::stock_tables::tables())
        .chain(aifina_schema_gen::ai_chat_tables())
        .chain(aifina_schema_gen::agent_tables::tables())
        .chain(aifina_schema_gen::legal_tables::tables())
        .chain(aifina_schema_gen::catering_tables::tables())
        .chain(aifina_schema_gen::seller_report_tables::tables())
        .chain(aifina_schema_gen::construction_tables::tables())
        .chain(aifina_schema_gen::holding_tables::tables())
        .chain(std::iter::once(
            aifina_schema_gen::sibling_basis::basis_table_spec(),
        ))
        .chain(
            aifina_schema_gen::reghub_tables::tables()
                .into_iter()
                .filter(|s| {
                    matches!(
                        s.name,
                        "plg_module_epoch" | "reghub_capability_tokens" | "reghub_delivery"
                    )
                }),
        )
}

/// Applies all 3 P2.3 Data-Plane DDL migrations and P2.6 Data-Plane licensing migrations idempotently.
pub async fn apply_data_plane_p23_migrations(admin_pool: &PgPool) -> Result<(), PgStoreError> {
    for (label, sql) in [
        ("p23_tables", ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL),
        ("p23_triggers", ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL),
        ("p23_helpers", ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL),
        ("p26_licensing", DATA_PLANE_P26_LICENSING_DDL_SQL),
        (
            "seat_leases",
            aifina_schema_gen::seat_lease_tables::postgres().as_str(),
        ),
        ("p26_credits", DATA_PLANE_P26_CREDITS_DDL_SQL),
        ("p27_partner_tx2", DATA_PLANE_P27_PARTNER_TX2_DDL_SQL),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(admin_pool)
            .await
            .map_err(|e| {
                PgStoreError::Backend(format!("data-plane {label} migration failed: {e}"))
            })?;
    }
    crate::sdk_adapters::PgSdkAdapterBundle::apply_schema(admin_pool)
        .await
        .map_err(|e| PgStoreError::Backend(e.detail))?;
    crate::adapters::metadata::apply_metadata_migration(admin_pool).await?;
    crate::adapters::coa::apply_coa_dimensions_migration(admin_pool).await?;
    crate::apply_journal_migration(admin_pool).await?;
    crate::apply_settlement_migration(admin_pool).await?;
    crate::adapters::finbridge::migration::install(admin_pool).await?;
    crate::apply_month_close_migration(admin_pool).await?;
    crate::adapters::tax::migrate(admin_pool).await?;
    crate::adapters::ru_vat::migrate(admin_pool).await?;
    crate::adapters::ru_regimes::migrate(admin_pool).await?;
    let mut tx = admin_pool
        .begin()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    sqlx::raw_sql("ALTER TABLE IF EXISTS agt_session ADD COLUMN IF NOT EXISTS is_tainted BOOLEAN NOT NULL DEFAULT FALSE;").execute(&mut *tx).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
    sqlx::raw_sql("ALTER TABLE IF EXISTS public.agt_run
        ADD COLUMN IF NOT EXISTS reserved_microcredits BIGINT NOT NULL DEFAULT 0 CHECK(reserved_microcredits>=0),
        ADD COLUMN IF NOT EXISTS captured_microcredits BIGINT NOT NULL DEFAULT 0 CHECK(captured_microcredits>=0)")
        .execute(&mut *tx).await.map_err(|e| PgStoreError::Backend(e.to_string()))?;
    sqlx::raw_sql(AssertSqlSafe(aifina_schema_gen::onboarding_tables::ddl(
        true,
    )))
    .execute(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(format!("onboarding migration failed: {e}")))?;
    for table in data_plane_registers() {
        if table.name == "agt_events" {
            sqlx::raw_sql("DO $$ BEGIN IF to_regclass('public.agt_events') IS NOT NULL AND NOT EXISTS(SELECT 1 FROM pg_attribute WHERE attrelid=to_regclass('public.agt_events') AND attname='confirmation_id') THEN ALTER TABLE public.agt_events ADD COLUMN confirmation_id TEXT, ADD COLUMN hitl_decision TEXT CHECK(hitl_decision IN ('approve','reject','edit_and_commit')), ADD CHECK ((confirmation_id IS NULL)=(hitl_decision IS NULL)), ADD FOREIGN KEY(org_id,run_id,confirmation_id) REFERENCES public.agt_confirmation_tokens(org_id,run_id,id); END IF; END $$;").execute(&mut *tx).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
        }
        let sql = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    }
    sqlx::raw_sql(AssertSqlSafe(
        aifina_schema_gen::reghub_tables::read_only_guards(true),
    ))
    .execute(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    let vector: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT FROM pg_extension WHERE extname='vector')")
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    if vector {
        let sql = aifina_schema_gen::scenario_tables::embedding_ddl(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        sqlx::raw_sql(AssertSqlSafe(sql))
            .execute(&mut *tx)
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    }
    sqlx::raw_sql(
        "ALTER TABLE IF EXISTS public.mkt_seller_report_line
        ADD COLUMN IF NOT EXISTS buyer_segment TEXT COLLATE \"C\",
        ADD COLUMN IF NOT EXISTS economic_date TEXT COLLATE \"C\",
        ADD COLUMN IF NOT EXISTS redemption_date TEXT COLLATE \"C\",
        ADD COLUMN IF NOT EXISTS buyer_paid_minor BIGINT,
        ADD COLUMN IF NOT EXISTS vat_rate_code TEXT COLLATE \"C\",
        ADD COLUMN IF NOT EXISTS buyer_tax_id TEXT COLLATE \"C\",
        ADD COLUMN IF NOT EXISTS marketplace_buyout BOOLEAN,
        ADD COLUMN IF NOT EXISTS reward_minor BIGINT,
        ADD COLUMN IF NOT EXISTS services_before_discount_minor BIGINT,
        ADD COLUMN IF NOT EXISTS services_after_discount_minor BIGINT,
        ADD COLUMN IF NOT EXISTS redeemed_points_minor BIGINT,
        ADD COLUMN IF NOT EXISTS document_ref TEXT COLLATE \"C\",
        ADD COLUMN IF NOT EXISTS origin_consumption_id TEXT COLLATE \"C\";
        DO $$ DECLARE fk text;
        BEGIN
          SELECT conname INTO fk FROM pg_constraint
          WHERE conrelid='public.mkt_seller_report_line'::regclass AND contype='f'
            AND pg_get_constraintdef(oid) LIKE 'FOREIGN KEY (org_id, origin_consumption_id) REFERENCES inv_cost_consumption(org_id, id)%';
          IF fk IS NULL THEN
            ALTER TABLE public.mkt_seller_report_line ADD FOREIGN KEY (org_id,origin_consumption_id)
              REFERENCES public.inv_cost_consumption(org_id,id);
          ELSE
            EXECUTE format('ALTER TABLE public.mkt_seller_report_line VALIDATE CONSTRAINT %I', fk);
          END IF;
        END $$;",
    )
    .execute(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    tx.commit()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    Ok(())
}

/// Applies P2.6 Data-Plane licensing & ControLLM credit migrations idempotently.
pub async fn apply_data_plane_p26_licensing_migrations(
    admin_pool: &PgPool,
) -> Result<(), PgStoreError> {
    for (label, sql) in [
        ("p26_licensing", DATA_PLANE_P26_LICENSING_DDL_SQL),
        (
            "seat_leases",
            aifina_schema_gen::seat_lease_tables::postgres().as_str(),
        ),
        ("p26_credits", DATA_PLANE_P26_CREDITS_DDL_SQL),
        ("p27_partner_tx2", DATA_PLANE_P27_PARTNER_TX2_DDL_SQL),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(admin_pool)
            .await
            .map_err(|e| {
                PgStoreError::Backend(format!("data-plane {label} migration failed: {e}"))
            })?;
    }
    Ok(())
}
