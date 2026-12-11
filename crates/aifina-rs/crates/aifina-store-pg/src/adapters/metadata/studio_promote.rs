//! PostgreSQL 19 `TenantTx` (8 GUC) adapter for 3-phase online `Promote to Code Module` (`T13`).

use aifina_core::ProblemDetails;
use aifina_schema_gen::promote_ddl::{
    CompiledPromoteDdl, ZeroDowntimeSqlLint, validate_plg_table_name,
};
use aifina_studio::promote::{
    BACKFILL_MAX_BATCH_ROWS, PromotedRowPayload, PromotionDescriptor, StorageTier,
    advisory_lock_key_fnv1a32, promote_problem,
};
use sqlx::AssertSqlSafe;

use crate::{PgStoreError, TenantTx, t07_safe_chunk_rows};

/// Transaction-local lock timeout guarding online expand and cutover statements (`T13`).
pub const LOCK_TIMEOUT_SQL: &str = "SET LOCAL lock_timeout = '2s'";
/// Transaction-scoped advisory lock acquired on `(org_id || ':' || ir_uid)` at Phase 3 cutover.
pub const ADVISORY_XACT_LOCK_SQL: &str = "SELECT pg_advisory_xact_lock($1::BIGINT)";
const UPSERT_RUN: &str = "INSERT INTO public.studio_promote_run(org_id,is_sandbox,id,module_key,ir_uid,physical_table_name,promotion_epoch,state,read_from,backfill_watermark_id,xor_sha256_cst,xor_sha256_plg,pre_cutover_xor_sha256,post_cutover_xor_sha256,started_at_ms,cutover_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16) ON CONFLICT(org_id,is_sandbox,id) DO UPDATE SET state=EXCLUDED.state,read_from=EXCLUDED.read_from,backfill_watermark_id=EXCLUDED.backfill_watermark_id,xor_sha256_cst=EXCLUDED.xor_sha256_cst,xor_sha256_plg=EXCLUDED.xor_sha256_plg,pre_cutover_xor_sha256=EXCLUDED.pre_cutover_xor_sha256,post_cutover_xor_sha256=EXCLUDED.post_cutover_xor_sha256,cutover_at_ms=EXCLUDED.cutover_at_ms";
const UPSERT_MAP: &str = "INSERT INTO public.ext_physical_name_map(org_id,is_sandbox,module_key,ir_uid,physical_table_name,logical_key,entity_kind,storage_tier,created_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(org_id,module_key,ir_uid) DO UPDATE SET logical_key=EXCLUDED.logical_key,storage_tier=EXCLUDED.storage_tier";

/// Computes the deterministic FNV-1a 32-bit advisory lock key for `(org_id, ir_uid)`.
#[must_use]
pub fn entity_advisory_lock_key(org_id: &str, ir_uid: &str) -> i64 {
    advisory_lock_key_fnv1a32(org_id, ir_uid)
}

/// Builds the Phase 2 idempotent backfill `INSERT ... ON CONFLICT (org_id, id) DO NOTHING` SQL.
pub fn backfill_insert_sql(table: &str) -> Result<String, ProblemDetails> {
    validate_plg_table_name(table).map_err(|e| {
        promote_problem(
            422,
            "aifina.promote.invalid_table_name",
            e.to_string(),
            "Use plg_<short>_<uid8>.",
        )
    })?;
    Ok(format!(
        "INSERT INTO public.\"{table}\"(org_id,id,is_sandbox,entity_key,amount_minor,currency_code,data_json,updated_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7::jsonb,$8) ON CONFLICT (org_id,id) DO NOTHING"
    ))
}

/// Builds the Phase 1/2 Dual-Write `INSERT ... ON CONFLICT (org_id, id) DO UPDATE` SQL.
pub fn dual_write_upsert_sql(table: &str) -> Result<String, ProblemDetails> {
    validate_plg_table_name(table).map_err(|e| {
        promote_problem(
            422,
            "aifina.promote.invalid_table_name",
            e.to_string(),
            "Use plg_<short>_<uid8>.",
        )
    })?;
    Ok(format!(
        "INSERT INTO public.\"{table}\"(org_id,id,is_sandbox,entity_key,amount_minor,currency_code,data_json,updated_at_ms) VALUES($1,$2,$3,$4,$5,$6,$7::jsonb,$8) ON CONFLICT (org_id,id) DO UPDATE SET amount_minor=EXCLUDED.amount_minor,currency_code=EXCLUDED.currency_code,data_json=EXCLUDED.data_json,updated_at_ms=EXCLUDED.updated_at_ms"
    ))
}

fn pg_err(e: impl std::fmt::Display) -> PgStoreError {
    PgStoreError::Backend(e.to_string())
}

/// Sets `SET LOCAL lock_timeout = '2s'` and acquires `pg_advisory_xact_lock` inside [`TenantTx`].
pub async fn acquire_promote_xact_lock(
    tx: &mut TenantTx<'_>,
    org_id: &str,
    ir_uid: &str,
) -> Result<i64, PgStoreError> {
    let key = entity_advisory_lock_key(org_id, ir_uid);
    sqlx::raw_sql(LOCK_TIMEOUT_SQL)
        .execute(tx.conn())
        .await
        .map_err(pg_err)?;
    sqlx::query(ADVISORY_XACT_LOCK_SQL)
        .bind(key)
        .execute(tx.conn())
        .await
        .map_err(pg_err)?;
    Ok(key)
}

/// Validates expand-only DDL with [`ZeroDowntimeSqlLint`] and applies it inside [`TenantTx`].
pub async fn expand_physical_table_in_tx(
    tx: &mut TenantTx<'_>,
    ddl: &CompiledPromoteDdl,
) -> Result<(), PgStoreError> {
    validate_plg_table_name(&ddl.table_name).map_err(pg_err)?;
    ZeroDowntimeSqlLint::check_sql(&ddl.pg19_sql).map_err(pg_err)?;
    sqlx::raw_sql(AssertSqlSafe(ddl.pg19_sql.clone()))
        .execute(tx.conn())
        .await
        .map_err(pg_err)?;
    Ok(())
}

/// Persists `studio_promote_run` and `ext_physical_name_map` transitions inside [`TenantTx`].
pub async fn upsert_promote_state_in_tx(
    tx: &mut TenantTx<'_>,
    d: &PromotionDescriptor,
    logical_key: &str,
    entity_kind: &str,
    tier: StorageTier,
) -> Result<(), PgStoreError> {
    sqlx::query(UPSERT_RUN)
        .bind(&d.org_id)
        .bind(d.is_sandbox)
        .bind(&d.run_id)
        .bind(&d.module_key)
        .bind(&d.ir_uid)
        .bind(&d.physical_table_name)
        .bind(d.promotion_epoch)
        .bind(d.phase.as_str())
        .bind(d.read_from.as_str())
        .bind(d.backfill_watermark_id.as_deref())
        .bind(d.xor_sha256_cst.as_slice())
        .bind(d.xor_sha256_plg.as_slice())
        .bind(d.pre_cutover_xor_sha256.as_ref().map(<[u8; 32]>::as_slice))
        .bind(d.post_cutover_xor_sha256.as_ref().map(<[u8; 32]>::as_slice))
        .bind(d.started_at_ms)
        .bind(d.cutover_at_ms)
        .execute(tx.conn())
        .await
        .map_err(pg_err)?;
    sqlx::query(UPSERT_MAP)
        .bind(&d.org_id)
        .bind(d.is_sandbox)
        .bind(&d.module_key)
        .bind(&d.ir_uid)
        .bind(&d.physical_table_name)
        .bind(logical_key)
        .bind(entity_kind)
        .bind(tier.as_str())
        .bind(d.started_at_ms)
        .execute(tx.conn())
        .await
        .map_err(pg_err)?;
    Ok(())
}

/// Inserts a `T07`-bounded backfill batch via `ON CONFLICT (org_id, id) DO NOTHING` inside [`TenantTx`].
pub async fn backfill_chunk_do_nothing_in_tx(
    tx: &mut TenantTx<'_>,
    d: &PromotionDescriptor,
    rows: &[PromotedRowPayload],
) -> Result<usize, PgStoreError> {
    let sql = backfill_insert_sql(&d.physical_table_name).map_err(pg_err)?;
    let mut inserted = 0usize;
    for chunk in rows.chunks(t07_safe_chunk_rows(8).min(BACKFILL_MAX_BATCH_ROWS)) {
        for r in chunk {
            let res = sqlx::query(AssertSqlSafe(sql.clone()))
                .bind(&d.org_id)
                .bind(&r.id)
                .bind(d.is_sandbox)
                .bind(&r.entity_key)
                .bind(r.amount_minor)
                .bind(&r.currency)
                .bind(&r.data_jcs)
                .bind(r.updated_at_ms)
                .execute(tx.conn())
                .await
                .map_err(pg_err)?;
            inserted += usize::try_from(res.rows_affected()).unwrap_or(0);
        }
    }
    Ok(inserted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_schema_gen::{baseline_table_specs, is_metadata_table};
    use std::path::Path;

    #[test]
    fn pg_promote_rls_advisory_xact_lock_and_migration() -> Result<(), Box<dyn std::error::Error>> {
        let pg_sql = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../../migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
        )?;
        let specs = baseline_table_specs();
        for tbl in ["studio_promote_run", "ext_physical_name_map"] {
            assert!(is_metadata_table(tbl) && specs.iter().any(|s| s.name == tbl));
            assert!(
                pg_sql.contains(&format!("CREATE TABLE IF NOT EXISTS public.{tbl}"))
                    && pg_sql.contains(&format!(
                        "CALL axioma.install_paired_force_rls('public', '{tbl}', 'org_id'"
                    ))
                    && pg_sql.contains(&format!("CREATE POLICY studio_branch ON public.{tbl}"))
            );
        }
        assert!(
            LOCK_TIMEOUT_SQL == "SET LOCAL lock_timeout = '2s'"
                && ADVISORY_XACT_LOCK_SQL.contains("pg_advisory_xact_lock")
                && !ADVISORY_XACT_LOCK_SQL.contains("pg_advisory_lock(")
        );
        ZeroDowntimeSqlLint::check_sql(&format!("{LOCK_TIMEOUT_SQL}; {ADVISORY_XACT_LOCK_SQL};"))?;
        assert_eq!(
            entity_advisory_lock_key(
                "org_01J9Z8Y7X6W5V4T3S2R1Q0P9A1",
                "01950000-0000-7000-8000-000000000001"
            ),
            advisory_lock_key_fnv1a32(
                "org_01J9Z8Y7X6W5V4T3S2R1Q0P9A1",
                "01950000-0000-7000-8000-000000000001"
            )
        );
        assert!(
            backfill_insert_sql("plg_acme_fleet_00000001")?
                .contains("ON CONFLICT (org_id,id) DO NOTHING")
        );
        assert!(
            dual_write_upsert_sql("plg_acme_fleet_00000001")?
                .contains("ON CONFLICT (org_id,id) DO UPDATE")
        );
        assert!(backfill_insert_sql("cst_record").is_err());
        Ok(())
    }
}
