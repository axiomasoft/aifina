//! Transactional upgrade from the previous shared rule catalog.
use crate::PgStoreError;
use sqlx::{AssertSqlSafe, PgPool};

/// Upgrade existing catalog rows and install the tax tables under the migration role.
pub async fn migrate(pool: &PgPool) -> Result<(), PgStoreError> {
    let backend = |e: sqlx::Error| PgStoreError::Backend(e.to_string());
    let mut tx = pool.begin().await.map_err(backend)?;
    sqlx::query("SELECT pg_advisory_xact_lock(7320040101)")
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    let legacy:bool=sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name='tax_rule' AND column_name='rule_key') AND NOT EXISTS (SELECT 1 FROM information_schema.columns WHERE table_schema='public' AND table_name='tax_rule' AND column_name='org_id')").fetch_one(&mut *tx).await.map_err(backend)?;
    let mut ddl = aifina_schema_gen::tax_tables::upgrade_sql(true, legacy)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    ddl.push_str(
        &aifina_schema_gen::regcloud_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str(
        &aifina_schema_gen::ru_usn_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str(
        &aifina_schema_gen::primary_doc_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str(
        &aifina_schema_gen::edo_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str("ALTER TABLE doc_edo_envelope ALTER COLUMN document_id DROP NOT NULL;");
    ddl.push_str(super::ru_tks::MIGRATION);
    ddl.push_str("ALTER TABLE ru_tks_demand ADD COLUMN IF NOT EXISTS fns_authority_code TEXT COLLATE \"C\" CHECK (length(fns_authority_code)=4);");
    ddl.push_str(
        &aifina_schema_gen::archive_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str(&aifina_schema_gen::bank_tables::acquiring_pg_upgrade());
    ddl.push_str(crate::treasury::MIGRATION);
    ddl.push_str("ALTER TABLE bnk_connection ADD COLUMN IF NOT EXISTS igk_contract_id TEXT COLLATE \"C\", ADD COLUMN IF NOT EXISTS expires_at_ms BIGINT NOT NULL DEFAULT 0, ADD COLUMN IF NOT EXISTS refresh_pending BIGINT NOT NULL DEFAULT 0 CHECK (refresh_pending IN (0,1));");
    sqlx::raw_sql(AssertSqlSafe(ddl))
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    sqlx::raw_sql(crate::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL)
        .execute(&mut *tx)
        .await
        .map_err(backend)?;
    tx.commit().await.map_err(backend)
}

pub(crate) mod transaction;
use aifina_pack_ru_bank::storage as bank;
use aifina_pack_ru_connector::bfo;
use aifina_pack_ru_connector::{archive, assets_repo, edo_commands as edo, ocr, ukep};
/// Capability registry shared with direct CQRS and the native bridge.
pub fn command_ability(key: &str) -> Option<&'static str> {
    (key == ocr::INTAKE)
        .then_some("doc.primary.draft")
        .or_else(|| bfo::ability(key))
        .or_else(|| assets_repo::command_ability(key))
        .or_else(|| archive::command_ability(key))
        .or_else(|| super::primary_docs::command_ability(key))
        .or_else(|| ukep::command_ability(key))
        .or_else(|| edo::command_ability(key))
        .or_else(|| bank::command_ability(key))
        .or_else(|| aifina_pack_ru_connector::tks::submission_orchestrator::command_ability(key))
}
/// Semantic views served by this transaction adapter.
pub fn query_ability(key: &str) -> Option<&'static str> {
    (key == ocr::GET)
        .then_some("doc.primary.read")
        .or_else(|| (key == bfo::VIEW).then_some("tax.calculation.run"))
        .or_else(|| assets_repo::query_ability(key))
        .or_else(|| (key == archive::MANIFEST).then_some(archive::EXPORT))
        .or_else(|| aifina_docs::storage::query_ability(key))
        .or_else(|| ukep::query_ability(key))
        .or_else(|| edo::query_ability(key))
        .or_else(|| bank::query_ability(key))
        .or_else(|| aifina_pack_ru_connector::tks::submission_orchestrator::query_ability(key))
}

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
pub use bank::check_receipt;
use serde_json::Value;
pub(crate) async fn verify_org(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
) -> Result<(), PgStoreError> {
    aifina_tax::adapters::dispatch::verify_org(&mut transaction::Transaction(conn), ctx)
        .await
        .map_err(PgStoreError::Metadata)
}
/// Dispatch using the authenticated writer's existing connection.
pub async fn command(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, command_ability(key), false)?;
    let raw = canonicalize_jcs_string(payload).map_err(aifina_tax::adapters::storage::failure)?;
    if bfo::ability(key).is_some() {
        return super::ru_tks::bfo::command(conn, ctx, key, &raw, now).await;
    }
    if assets_repo::command_ability(key).is_some() {
        if crate::current_pg_sandbox_mode() {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "asset accounting requires a live organization",
            )
            .with_status(403));
        }
        return assets_repo::command(&mut transaction::Transaction(conn), ctx, key, &raw, now)
            .await;
    }
    if archive::command_ability(key).is_some() {
        if crate::current_pg_sandbox_mode() {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "archive requires a live organization",
            )
            .with_status(403));
        }
        return archive::command(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            &raw,
            now,
            true,
        )
        .await;
    }
    if key == ocr::INTAKE {
        if crate::current_pg_sandbox_mode() {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "OCR requires a live organization",
            )
            .with_status(403));
        }
        return ocr::storage::save(&mut transaction::Transaction(conn), ctx, &raw, now).await;
    }
    if super::primary_docs::command_ability(key).is_some() {
        return super::primary_docs::command(conn, ctx, key, &raw, idempotency, now).await;
    }
    if ukep::command_ability(key).is_some() {
        return super::ukep_mchd::command(conn, ctx, key, payload, now).await;
    }
    if edo::command_ability(key).is_some() {
        if crate::current_pg_sandbox_mode() {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "EDO requires a live organization",
            )
            .with_status(403));
        }
        return edo::enqueue(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            payload,
            idempotency,
        )
        .await;
    }
    if bank::command_ability(key).is_some() {
        return bank::enqueue(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            &raw,
            idempotency,
            now,
        )
        .await;
    }
    aifina_pack_ru_connector::tks::submission_orchestrator::command(
        &mut transaction::Transaction(conn),
        &aifina_wasm_host::tax_pack_host::CountryPackHost,
        ctx,
        key,
        &raw,
        idempotency,
        now,
        "encode(f.payload,'hex')",
    )
    .await
}
/// Return a consistent tax read to the semantic query transport.
pub async fn query(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now: i64,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, query_ability(key), false)?;
    if key == bfo::VIEW {
        return bfo::query(
            &mut transaction::Transaction(conn),
            ctx,
            &canonicalize_jcs_string(filters).map_err(aifina_tax::adapters::storage::failure)?,
        )
        .await;
    }
    if assets_repo::query_ability(key).is_some() {
        let raw = aifina_core::canonicalize_jcs_string(filters)
            .map_err(aifina_tax::adapters::storage::failure)?;
        return assets_repo::query(&mut transaction::Transaction(conn), ctx, key, &raw).await;
    }
    if key == archive::MANIFEST {
        return archive::query(
            &mut transaction::Transaction(conn),
            ctx,
            filters["id"].as_str(),
        )
        .await;
    }
    if key == ocr::GET {
        return ocr::storage::get(
            &mut transaction::Transaction(conn),
            ctx,
            filters["id"].as_str(),
        )
        .await;
    }
    if aifina_docs::storage::query_ability(key).is_some() {
        return aifina_pack_ru_connector::primary_print::query(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            filters["id"].as_str(),
            now,
        )
        .await;
    }
    if ukep::query_ability(key).is_some() {
        return ukep::query(&mut transaction::Transaction(conn), ctx, key, filters, now).await;
    }
    if edo::query_ability(key).is_some() {
        return edo::envelopes(&mut transaction::Transaction(conn), ctx).await;
    }
    if bank::query_ability(key).is_some() {
        let filters =
            canonicalize_jcs_string(filters).map_err(aifina_tax::adapters::storage::failure)?;
        let raw = bank::query(&mut transaction::Transaction(conn), ctx, key, &filters).await?;
        return Ok(aifina_ports::QueryPage {
            data: serde_json::from_str(&raw).map_err(aifina_tax::adapters::storage::failure)?,
            next_cursor: None,
        });
    }
    let raw = canonicalize_jcs_string(filters).map_err(aifina_tax::adapters::storage::failure)?;
    let result = aifina_pack_ru_connector::tks::submission_orchestrator::query(
        &mut transaction::Transaction(conn),
        ctx,
        key,
        &raw,
        now,
        "encode(f.payload,'hex')",
    )
    .await?;
    Ok(aifina_ports::QueryPage {
        data: serde_json::from_str(&result).map_err(aifina_tax::adapters::storage::failure)?,
        next_cursor: None,
    })
}

/// Persist a committed tax refusal as the same RFC 9457 response on replay.
pub(crate) fn response(
    key: &str,
    status: i32,
    raw: String,
) -> Result<(i32, String), crate::PgStoreError> {
    if command_ability(key).is_some() {
        let v: Value =
            serde_json::from_str(&raw).map_err(|e| crate::PgStoreError::Backend(e.to_string()))?;
        let data = v.get("data").unwrap_or(&v);
        if let Err(problem) = check_receipt(key, &data.to_string()) {
            let body = canonicalize_jcs_string(&problem)
                .map_err(|e| crate::PgStoreError::Backend(e.to_string()))?;
            return Ok((i32::from(problem.status), body));
        }
    }
    Ok((status, raw))
}
pub(crate) fn check_response(key: &str, raw: &str) -> Result<(), ProblemDetails> {
    if command_ability(key).is_some()
        && let Ok(problem) = serde_json::from_str::<ProblemDetails>(raw)
    {
        return Err(problem);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn asset_wiring_smoke_pg_dispatch_and_tenant_ddl() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            super::command_ability("assets.revise"),
            Some("assets.lifecycle.post")
        );
        assert_eq!(
            super::query_ability("assets.card"),
            Some("assets.card.read")
        );
        for table in aifina_schema_gen::asset_tables::tables() {
            let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table)?;
            assert!(ddl.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                table.name
            )));
            if table.name == "fa_asset_revision" {
                assert!(ddl.contains("excl_fa_asset_revision_active_slice"));
            }
        }
        Ok(())
    }
}
