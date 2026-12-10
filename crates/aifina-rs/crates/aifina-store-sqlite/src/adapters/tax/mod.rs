//! Tax catalog upgrade on the already-fenced standalone writer.
use crate::standalone_db_opener::SqliteOpenError;
use rusqlite::Connection;
/// Apply the same table specs used by the server, preserving all historical rows.
pub fn migrate(conn: &Connection) -> Result<(), SqliteOpenError> {
    if conn.is_autocommit() {
        return Err(SqliteOpenError::Backend(
            "tax upgrade requires an active writer transaction".into(),
        ));
    }
    let backend = |e: rusqlite::Error| SqliteOpenError::Backend(e.to_string());
    let upgrade_receipt:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='local_cmd_receipt') AND NOT EXISTS(SELECT 1 FROM pragma_table_info('local_cmd_receipt') WHERE name='result_jcs') AS required",[],|row|row.get("required")).map_err(backend)?;
    if upgrade_receipt {
        conn.execute_batch("ALTER TABLE local_cmd_receipt ADD COLUMN result_jcs TEXT")
            .map_err(backend)?;
    }
    let legacy:bool=conn.query_row("SELECT EXISTS (SELECT 1 FROM pragma_table_info('tax_rule') WHERE name='rule_key') AND NOT EXISTS (SELECT 1 FROM pragma_table_info('tax_rule') WHERE name='org_id') AS legacy",[],|row|row.get("legacy")).map_err(backend)?;
    let mut sql = aifina_schema_gen::tax_tables::catalog_upgrade_sql(false, legacy)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    sql.push_str(
        &aifina_schema_gen::sibling_replay::replay_schema(false)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?,
    );
    sql.push_str(include_str!("../../../sql/sys_outbox.sql"));
    sql.push_str(
        &aifina_schema_gen::primary_doc_tables::upgrade_sql(false)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?,
    );
    sql.push_str(super::ru_tks::MIGRATION);
    sql.push_str(
        &aifina_schema_gen::archive_tables::upgrade_sql(false)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?,
    );
    crate::treasury::upgrade_acquiring(conn).map_err(backend)?;
    sql.push_str(crate::treasury::MIGRATION);
    conn.execute_batch(&sql).map_err(backend)?;
    super::schema_upgrade::install_cdc_if_enabled(
        conn,
        include_str!(concat!(env!("OUT_DIR"), "/procurement_cdc.sql")),
    )
    .map_err(backend)?;
    super::schema_upgrade::rename_prefixed_column(conn, "auth_jti_seen", "sibling_policy_epoch")
        .map_err(backend)?;
    let authority:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('ru_tks_demand') WHERE name='fns_authority_code')",[],|row|row.get(0)).map_err(backend)?;
    if !authority {
        conn.execute_batch("ALTER TABLE ru_tks_demand ADD COLUMN fns_authority_code TEXT CHECK(length(fns_authority_code)=4)").map_err(backend)?;
    }
    crate::edo_repo::upgrade(conn)?;
    let has_earmark:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('bnk_connection') WHERE name='igk_contract_id')",[],|row|row.get(0)).map_err(backend)?;
    if !has_earmark {
        conn.execute_batch("ALTER TABLE bnk_connection ADD COLUMN igk_contract_id TEXT CHECK(igk_contract_id IS NULL OR length(igk_contract_id) BETWEEN 30 AND 31)").map_err(backend)?;
    }
    let legacy_bank:bool=conn.query_row("SELECT NOT EXISTS(SELECT 1 FROM pragma_table_info('bnk_connection') WHERE name='refresh_pending')",[],|row|row.get(0)).map_err(backend)?;
    if legacy_bank {
        conn.execute_batch("ALTER TABLE bnk_connection ADD COLUMN expires_at_ms INTEGER NOT NULL DEFAULT 0; ALTER TABLE bnk_connection ADD COLUMN refresh_pending INTEGER NOT NULL DEFAULT 0 CHECK (refresh_pending IN (0,1));").map_err(backend)?;
    }
    crate::standalone_db_opener::verify_foreign_keys_barrier(conn)
}

pub(crate) mod transaction;
use super::{stock, stock_storage};
use aifina_bridges::sibling::deal;
use aifina_core::{OrgId, PrefixedUlid};
use aifina_pack_ru_bank::storage as bank;
use aifina_pack_ru_connector::bfo;
use aifina_pack_ru_connector::{archive, assets_repo, edo_commands as edo, ocr, ukep};
use aifina_stock::{LockedItem, PostingPlan, StockPostingPort};
/// Capability registry shared with direct CQRS and the native bridge.
pub fn command_ability(key: &str) -> Option<&'static str> {
    (key == ocr::INTAKE)
        .then_some("doc.primary.draft")
        .or_else(|| stock::command_ability(key))
        .or_else(|| super::sibling::command_ability(key))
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
        .or_else(|| {
            (matches!(key, stock::BALANCE | aifina_config_trade::stocktake::GET))
                .then_some("inventory.stock.read")
        })
        .or_else(|| super::sibling::query_ability(key))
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
pub use aifina_tax::adapters::dispatch::authorize;
use aifina_tax::adapters::storage::failure;
pub use bank::check_receipt;
use futures_util::FutureExt;
use serde_json::Value;
/// Dispatch inside the caller's LocalImmediateTx.
pub fn command(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    payload: &Value,
    idempotency: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    if conn.is_autocommit() {
        return Err(failure("active transaction required"));
    }
    super::sibling::admit_unsigned_command(key)?;
    aifina_tax::adapters::dispatch::authorize(ctx, command_ability(key), true)?;
    let raw = canonicalize_jcs_string(payload).map_err(failure)?;
    let result = if stock::command_ability(key).is_some() {
        immediate(async {
            let mut tx = transaction::Transaction(conn);
            let run = stock::Execution {
                ctx,
                key: idempotency,
                now,
                hash: aifina_core::jcs_sha256_hex(payload).map_err(failure)?,
            };
            let posted = stock::post(&mut tx, &run, key, &raw).await?;
            let mut repo = super::metadata::Repository {
                conn,
                ctx,
                now,
                sandbox: false,
            };
            posted.adjust(&mut repo, idempotency).await?;
            posted.finish(&mut tx, &ctx.org_id, now).await
        })?
    } else if key == deal::CREATE {
        let mut repo = super::metadata::Repository {
            conn,
            ctx,
            now,
            sandbox: false,
        };
        super::sibling::deals::create(&mut repo, ctx, payload, idempotency, now)
            .now_or_never()
            .ok_or_else(|| failure("SQLite deal write yielded"))??
    } else if bfo::ability(key).is_some() {
        super::ru_tks::bfo::command(conn, ctx, key, &raw, now)?
    } else if assets_repo::command_ability(key).is_some() {
        assets_repo::command(&mut transaction::Transaction(conn), ctx, key, &raw, now)
            .now_or_never()
            .ok_or_else(|| failure("SQLite asset write yielded"))??
    } else if archive::command_ability(key).is_some() {
        archive::command(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            &raw,
            now,
            false,
        )
        .now_or_never()
        .ok_or_else(|| failure("SQLite archive write yielded"))??
    } else if key == ocr::INTAKE {
        ocr::storage::save(&mut transaction::Transaction(conn), ctx, &raw, now)
            .now_or_never()
            .ok_or_else(|| failure("SQLite OCR write yielded"))??
    } else if super::primary_docs::command_ability(key).is_some() {
        super::primary_docs::command(conn, ctx, key, &raw, idempotency, now)
            .now_or_never()
            .ok_or_else(|| failure("SQLite command yielded"))??
    } else if ukep::command_ability(key).is_some() {
        super::ukep_mchd::command(conn, ctx, key, payload, now)?
    } else if edo::command_ability(key).is_some() {
        edo::enqueue(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            payload,
            idempotency,
        )
        .now_or_never()
        .ok_or_else(|| failure("SQLite EDO command yielded"))??
    } else if bank::command_ability(key).is_some() {
        bank::enqueue(
            &mut transaction::Transaction(conn),
            ctx,
            key,
            &raw,
            idempotency,
            now,
        )
        .now_or_never()
        .ok_or_else(|| failure("asynchronous SQLite write"))??
    } else {
        aifina_pack_ru_connector::tks::submission_orchestrator::command(
            &mut transaction::Transaction(conn),
            &aifina_tax_host::CountryPackHost,
            ctx,
            key,
            &raw,
            idempotency,
            now,
            "hex(f.payload)",
        )
        .now_or_never()
        .ok_or_else(|| failure("unexpected asynchronous storage call"))??
    };
    let item: Value = serde_json::from_str(&result).map_err(failure)?;
    conn.execute(
        include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
        rusqlite::params![
            ctx.org_id.as_str(),
            ctx.correlation_id.as_str(),
            now,
            idempotency,
            key,
            item["aggregateId"].as_str(),
            result
        ],
    )
    .map_err(failure)?;
    Ok(result)
}
/// Read in a single standalone snapshot.
pub fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now: i64,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    query_in_tx(
        &mut transaction::Transaction(conn),
        ctx,
        key,
        filters,
        now,
        true,
    )
    .now_or_never()
    .ok_or_else(|| failure("SQLite query yielded"))?
}

/// Authorize and execute a read on the local SQLite or routed PostgreSQL transaction.
pub async fn query_in_tx(
    tx: &mut impl aifina_pack_ru_bank::statement::StatementStore,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now: i64,
    local: bool,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    authorize(ctx, query_ability(key), local)?;
    if key == stock::BALANCE {
        return stock::query(tx, ctx, filters).await;
    }
    if key == aifina_config_trade::stocktake::GET {
        return super::stock_reconciliation::query(tx, ctx, filters).await;
    }
    if key == super::catering::DELTA {
        return super::catering::decision(tx, ctx, filters).await;
    }
    if matches!(key, deal::LIST | deal::BIND) {
        return super::sibling::deals::query(tx, ctx, key, filters, now).await;
    }
    if key == bfo::VIEW {
        return bfo::query(tx, ctx, &canonicalize_jcs_string(filters).map_err(failure)?).await;
    }
    if assets_repo::query_ability(key).is_some() {
        let raw = aifina_core::canonicalize_jcs_string(filters).map_err(failure)?;
        return assets_repo::query(tx, ctx, key, &raw).await;
    }
    if key == archive::MANIFEST {
        return archive::query(tx, ctx, filters["id"].as_str()).await;
    }
    if key == ocr::GET {
        return ocr::storage::get(tx, ctx, filters["id"].as_str()).await;
    }
    if aifina_docs::storage::query_ability(key).is_some() {
        return aifina_pack_ru_connector::primary_print::query(
            tx,
            ctx,
            key,
            filters["id"].as_str(),
            now,
        )
        .await;
    }
    if ukep::query_ability(key).is_some() {
        return ukep::query(tx, ctx, key, filters, now).await;
    }
    if edo::query_ability(key).is_some() {
        return edo::envelopes(tx, ctx).await;
    }
    let raw = canonicalize_jcs_string(filters).map_err(failure)?;
    let payload_hex = if local {
        "hex(f.payload)"
    } else {
        "encode(f.payload,'hex')"
    };
    let result = if bank::query_ability(key).is_some() {
        bank::query(tx, ctx, key, &raw).await?
    } else {
        aifina_pack_ru_connector::tks::submission_orchestrator::query(
            tx,
            ctx,
            key,
            &raw,
            now,
            payload_hex,
        )
        .await?
    };
    Ok(aifina_ports::QueryPage {
        data: serde_json::from_str(&result).map_err(failure)?,
        next_cursor: None,
    })
}

// rusqlite finishes synchronously. Resolve before constructing the port's Send future.
fn immediate<T>(f: impl Future<Output = Result<T, ProblemDetails>>) -> Result<T, ProblemDetails> {
    f.now_or_never()
        .ok_or_else(|| failure("SQLite stock operation yielded"))?
}
use super::periods::routing::SqlitePeriodRoutingRepo as RoutingRepo;
use aifina_ledger::application::periods::cost_adjustment::post_cost_adjustment_graph;

impl stock::StockWriter for transaction::Transaction<'_> {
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
    fn lock_item(
        &mut self,
        org: &OrgId,
        item: &PrefixedUlid,
    ) -> impl Future<Output = Result<LockedItem, ProblemDetails>> + Send {
        std::future::ready(immediate(stock_storage::lock_item(self, org, item)))
    }
    fn apply(
        &mut self,
        plan: &PostingPlan,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        std::future::ready(immediate(stock_storage::apply(self, plan)))
    }
}

#[cfg(test)]
mod asset_quarter_smoke;
#[cfg(test)]
mod selected_cash_tests;
