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
    let mut ddl = aifina_schema_gen::tax_tables::catalog_upgrade_sql(true, legacy)
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;
    ddl.push_str(
        &aifina_schema_gen::primary_doc_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str(
        &aifina_schema_gen::edo_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str("ALTER TABLE doc_edo_envelope ALTER COLUMN document_id DROP NOT NULL;");
    ddl.push_str(&super::ru_tks::migration().map_err(|e| PgStoreError::Backend(e.to_string()))?);
    ddl.push_str("ALTER TABLE ru_tks_demand ADD COLUMN IF NOT EXISTS fns_authority_code TEXT COLLATE \"C\" CHECK (length(fns_authority_code)=4);");
    ddl.push_str(
        &aifina_schema_gen::archive_tables::upgrade_sql(true)
            .map_err(|e| PgStoreError::Backend(e.to_string()))?,
    );
    ddl.push_str(&aifina_schema_gen::bank_tables::acquiring_pg_upgrade());
    ddl.push_str(&aifina_schema_gen::bank_tables::payment_pg_upgrade());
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
use aifina_assets::adapters::sql as assets_repo;
use aifina_bridges::sibling::deal;
use aifina_core::{OrgId, PrefixedUlid};
use aifina_stock::{LockedItem, PostingPlan, StockPostingPort};
use aifina_store_sqlite::adapters::tax::stock_command;
pub use aifina_store_sqlite::adapters::tax::{command_ability, query_ability};
use aifina_store_sqlite::adapters::{seller_reports, stock, stock_storage};
use aifina_store_sqlite::engines::bank::storage as bank;
use aifina_store_sqlite::engines::bfo;
use aifina_store_sqlite::engines::{archive, edo_commands as edo, ocr, ukep};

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
    aifina_store_sqlite::adapters::sibling::admit_unsigned_command(key)?;
    aifina_tax::adapters::dispatch::authorize(ctx, command_ability(key), false)?;
    let raw = canonicalize_jcs_string(payload).map_err(aifina_tax::adapters::storage::failure)?;
    if seller_reports::ability(key).is_some() {
        return seller_reports::command(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            payload,
            idempotency,
            now,
        )
        .await;
    }
    if stock::command_ability(key).is_some() {
        stock_live()?;
        let run = stock::Execution {
            ctx,
            key: idempotency,
            now,
            hash: aifina_core::jcs_sha256_hex(payload)
                .map_err(aifina_tax::adapters::storage::failure)?,
        };
        let mut tx = transaction::Transaction(conn);
        return stock_command(&mut tx, &run, key, payload, &raw).await;
    }
    if key == deal::CREATE {
        if crate::current_pg_sandbox_mode() {
            return Err(deal::hidden());
        }
        let mut repo = super::metadata::Repository {
            conn,
            ctx,
            now,
            sandbox: false,
        };
        return aifina_store_sqlite::adapters::sibling::deals::create(
            &mut repo,
            ctx,
            payload,
            idempotency,
            now,
        )
        .await;
    }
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
    aifina_store_sqlite::engines::tks::submission_orchestrator::command(
        &mut transaction::Transaction(conn),
        &aifina_tax_host::CountryPackHost,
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
    if key.starts_with("inventory.") {
        stock_live()?;
    }
    aifina_store_sqlite::adapters::tax::query_in_tx(
        &mut transaction::Transaction(conn),
        ctx,
        key,
        filters,
        now,
        false,
    )
    .await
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

fn stock_live() -> Result<(), ProblemDetails> {
    if crate::current_pg_sandbox_mode() {
        return Err(ProblemDetails::from_code(
            "aifina.authz.access_denied",
            "stock requires live scope",
        )
        .with_status(403));
    }
    Ok(())
}

use super::periods::routing::PgPeriodRoutingRepo as RoutingRepo;
use aifina_ledger::application::periods::cost_adjustment::post_cost_adjustment_graph;

impl stock::StockWriter for transaction::Transaction<'_> {
    async fn adjust(
        &mut self,
        run: &stock::Execution<'_>,
        posted: &stock::Posted,
    ) -> Result<(), ProblemDetails> {
        let stock::Execution { ctx, now, .. } = *run;
        let mut repo = super::metadata::Repository {
            conn: self.0,
            ctx,
            now,
            sandbox: false,
        };
        posted.adjust(&mut repo, run.key).await
    }
    async fn transfer_journal(
        &mut self,
        run: &stock::Execution<'_>,
        group: aifina_ledger::domain::journal::PostingGroup,
    ) -> Result<(), ProblemDetails> {
        super::journal::commit_document(self.0, run.ctx, group, run.key, run.now)
            .await
            .map(|_| ())
    }
    async fn allocate(
        &mut self,
        run: &stock::Execution<'_>,
        (cmd, graph, costs): stock::Adjustment,
    ) -> stock::Allocation {
        let mut repo = RoutingRepo::new(self.0, run.ctx, run.now, run.hash.clone(), run.key);
        post_cost_adjustment_graph(&mut repo, cmd, graph, &costs, run.now).await
    }
}
impl StockPostingPort for transaction::Transaction<'_> {
    type Error = ProblemDetails;
    async fn lock_item(
        &mut self,
        org: &OrgId,
        item: &PrefixedUlid,
    ) -> Result<LockedItem, ProblemDetails> {
        stock_storage::lock_item(self, org, item).await
    }
    async fn apply(&mut self, plan: &PostingPlan) -> Result<(), ProblemDetails> {
        stock_storage::apply(self, plan).await
    }
}
impl seller_reports::SellerWriter for transaction::Transaction<'_> {
    async fn pack_bytes(&mut self, org: &str, pack: &str) -> Result<Vec<u8>, ProblemDetails> {
        sqlx::query_scalar("SELECT pack_bytes FROM tax_pack_install WHERE org_id=$1 AND id=$2")
            .bind(org)
            .bind(pack)
            .fetch_one(&mut *self.0)
            .await
            .map_err(aifina_tax::adapters::storage::failure)
    }
    async fn seal_journal(
        &mut self,
        ctx: &TenantCtx,
        group: aifina_ledger::domain::journal::PostingGroup,
        key: &str,
        now: i64,
    ) -> Result<aifina_core::JournalEntryId, ProblemDetails> {
        let sealed = super::journal::commit_document(self.0, ctx, group, key, now).await?;
        sealed
            .identities
            .into_iter()
            .next()
            .map(|i| i.id)
            .ok_or_else(|| aifina_tax::adapters::storage::failure("missing statutory journal"))
    }
    async fn reverse_journal(
        &mut self,
        ctx: &TenantCtx,
        cmd: aifina_ledger::application::red_storno_service::ReverseCommand,
        key: &str,
        now: i64,
    ) -> Result<aifina_core::JournalEntryId, ProblemDetails> {
        let mut repo = super::journal::Repository {
            conn: self.0,
            ctx,
            now,
            soft_override: false,
            request_hash: aifina_core::jcs_sha256_hex(&cmd)
                .map_err(aifina_tax::adapters::storage::failure)?,
            key,
        };
        let sealed = aifina_ledger::application::red_storno_service::RedStornoService::reverse(
            &mut repo, cmd, now,
        )
        .await?;
        sealed
            .identities
            .into_iter()
            .next()
            .map(|i| i.id)
            .ok_or_else(|| aifina_tax::adapters::storage::failure("missing reversal journal"))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn stock_dispatch_and_rls() -> Result<(), Box<dyn std::error::Error>> {
        for key in ["inventory.receive", "inventory.issue", "inventory.transfer"] {
            assert_eq!(super::command_ability(key), Some("inventory.movement.post"));
        }
        assert_eq!(
            super::query_ability("inventory.balance"),
            Some("inventory.stock.read")
        );
        let tables: Vec<_> = crate::control_plane::migrations::data_plane_registers()
            .filter(|spec| {
                matches!(
                    spec.name,
                    "inv_stock_movement"
                        | "inv_cost_lot_state"
                        | "inv_cost_consumption"
                        | "inv_cost_adjustment"
                        | "inv_lot_lineage"
                )
            })
            .collect();
        assert_eq!(tables.len(), 5);
        for table in tables {
            let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table)?;
            assert!(ddl.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                table.name
            )));
        }
        let installer = crate::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL;
        assert!(installer.contains("ALTER TABLE %s FORCE ROW LEVEL SECURITY"));
        for policy in [
            "AS RESTRICTIVE FOR ALL",
            "AS PERMISSIVE FOR SELECT",
            "AS PERMISSIVE FOR INSERT",
            "AS PERMISSIVE FOR UPDATE",
        ] {
            assert!(installer.contains(&format!("{policy} TO axioma_app")));
        }
        Ok(())
    }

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

    #[test]
    fn seller_reports_pg_dispatch_and_rls() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            super::command_ability("sellers.report.stage"),
            Some("sellers.report.ingest_stage")
        );
        for key in ["sellers.report.post", "sellers.payout.reconcile"] {
            assert_eq!(super::command_ability(key), Some("sellers.report.post"));
        }
        assert_eq!(
            super::query_ability("sellers.report.get"),
            Some("sellers.report.read")
        );
        let found: Vec<_> = crate::control_plane::migrations::data_plane_registers()
            .filter(|t| t.name == aifina_schema_gen::seller_report_tables::reward_period::TABLE)
            .collect();
        assert_eq!(found.len(), 1);
        let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&found[0])?;
        assert!(ddl.contains(
            "CALL axioma.install_paired_force_rls('public', 'mkt_reward_netting_period', 'org_id'"
        ));
        Ok(())
    }

    #[test]
    fn eaeu_pg_dispatch_and_rls() -> Result<(), Box<dyn std::error::Error>> {
        use aifina_schema_gen::seller_report_tables::eaeu::{QUEUE_TABLE, STATEMENT_TABLE};
        for (key, expected) in [
            ("sellers.eaeu.confirm_0vat", "sellers.report.post"),
            ("sellers.eaeu.sweep_180d", "sellers.report.post"),
            ("sellers.eaeu.return_cancel", "sellers.report.post"),
            (
                "sellers.eaeu.submit_statform",
                "tax.declaration.sign_submit",
            ),
            (
                "sellers.eaeu.submit_knd1151088",
                "tax.declaration.sign_submit",
            ),
        ] {
            assert_eq!(super::command_ability(key), Some(expected));
            assert_eq!(super::seller_reports::ability(key), Some(expected));
        }
        let found: Vec<_> = crate::control_plane::migrations::data_plane_registers()
            .filter(|t| matches!(t.name, QUEUE_TABLE | STATEMENT_TABLE))
            .collect();
        assert_eq!(found.len(), 2);
        for table in found {
            let ddl = aifina_schema_gen::DualDbDdlCompiler::compile_pg19(&table)?;
            assert!(ddl.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                table.name
            )));
        }
        Ok(())
    }
}
