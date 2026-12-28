mod migration;
use crate::PgStoreError;
pub use migration::migrate;
pub(crate) mod transaction;
use aifina_core::{OrgId, PrefixedUlid};
use aifina_stock::{LockedItem, PostingPlan, StockPostingPort};
use aifina_store_sqlite::adapters::tax::dispatch::{self, Dispatch, Host};
pub use aifina_store_sqlite::adapters::tax::{command_ability, query_ability};
use aifina_store_sqlite::adapters::{seller_reports, stock, stock_storage};
use aifina_store_sqlite::engines::bank::storage as bank;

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
    let host = Host::Server {
        sandbox: crate::current_pg_sandbox_mode(),
    };
    let pending = dispatch::command_in_tx(
        &mut transaction::Transaction(conn),
        ctx,
        key,
        payload,
        idempotency,
        now,
        host,
    )
    .await?;
    match pending {
        Dispatch::Complete(receipt) => Ok(receipt),
        Dispatch::Deal => {
            if payload.get("schemaVersion").and_then(Value::as_str) == Some("2.0") {
                return super::sibling_draft_tx::dispatch_deal_v2_in_tx(
                    conn,
                    ctx,
                    payload,
                    idempotency,
                    now,
                )
                .await;
            }
            super::sibling_draft_tx::guard_legacy_write(conn, ctx, idempotency, payload).await?;
            let mut repo = super::metadata::Repository {
                conn,
                ctx,
                now,
                sandbox: false,
            };
            aifina_store_sqlite::adapters::sibling::deals::create(
                &mut repo,
                ctx,
                payload,
                idempotency,
                now,
            )
            .await
        }
        Dispatch::Filing(raw) => super::ru_tks::bfo::command(conn, ctx, key, &raw, now).await,
        Dispatch::Primary(raw) => {
            super::primary_docs::command(conn, ctx, key, &raw, idempotency, now).await
        }
        Dispatch::Signature => super::ukep_mchd::command(conn, ctx, key, payload, now).await,
    }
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
        Host::Server {
            sandbox: crate::current_pg_sandbox_mode(),
        }
        .stock_live()?;
    }
    let mut page = aifina_store_sqlite::adapters::tax::query_in_tx(
        &mut transaction::Transaction(conn),
        ctx,
        key,
        filters,
        now,
        false,
    )
    .await?;
    if key == "docs.workbench.journal"
        && page.data["journalEntryId"].is_string()
        && page.data.get("cmdReceiptId").is_none()
        && let Some(doc_id) = filters["id"].as_str()
        && let Ok(parsed_doc_id) = aifina_core::DocumentId::parse(doc_id)
    {
        let receipt: Option<(String,)> = sqlx::query_as(
            "SELECT id FROM cmd_receipt \
             WHERE org_id = $1 \
               AND command_type IN ('POST /api/v1/docs/primary/{docId}/post', 'docs.post_primary') \
               AND status = 'COMPLETED' \
               AND status_code = 200 \
               AND result_json IS NOT NULL \
               AND pg_input_is_valid(result_json, 'jsonb') \
               AND COALESCE(result_json::jsonb -> 'data' ->> 'aggregateId', result_json::jsonb ->> 'aggregateId') = $2 \
             ORDER BY updated_at DESC, id DESC LIMIT 1",
        )
        .bind(ctx.org_id.as_str())
        .bind(parsed_doc_id.as_str())
        .fetch_optional(&mut *conn)
        .await
        .map_err(|e| aifina_tax::adapters::storage::failure(e.to_string()))?;
        if let Some((raw_id,)) = receipt
            && let Ok(valid_id) = aifina_core::CommandReceiptId::parse(&raw_id)
            && let Some(obj) = page.data.as_object_mut()
        {
            obj.insert("cmdReceiptId".into(), serde_json::json!(valid_id));
        }
    }
    Ok(page)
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
        if let Err(problem) = bank::check_receipt_value(key, data) {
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
