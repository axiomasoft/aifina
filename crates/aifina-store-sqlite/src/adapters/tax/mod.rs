//! Tax catalog upgrade on the already-fenced standalone writer.
mod payment_upgrade;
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
    sql.push_str(&super::ru_tks::migration().map_err(|e| SqliteOpenError::Backend(e.to_string()))?);
    sql.push_str(
        &aifina_schema_gen::archive_tables::upgrade_sql(false)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?,
    );
    // Both rebuilds install the bank indexes, which already reference acquiring carry columns.
    crate::treasury::upgrade_acquiring(conn).map_err(backend)?;
    payment_upgrade::rebuild(conn)?;
    let mut upgraded_connection = false;
    if conn.table_exists(None, "bnk_connection").map_err(backend)? {
        for column in aifina_schema_gen::bank_tables::connection_upgrades() {
            if !conn
                .column_exists(None, "bnk_connection", column.name)
                .map_err(backend)?
            {
                upgraded_connection = true;
                conn.execute_batch(&format!(
                    "ALTER TABLE bnk_connection ADD COLUMN {}",
                    aifina_schema_gen::DualDbDdlCompiler::sqlite_strict_column(&column)
                ))
                .map_err(backend)?;
            }
        }
    }
    sql.push_str(crate::treasury::MIGRATION);
    conn.execute_batch(&sql).map_err(backend)?;
    // Existing CDC triggers name each column explicitly. Recompile their payloads
    // under the same migration lock as the lease columns.
    if upgraded_connection && conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='trg_core_organization_cdc_ins')",
        [], |r| r.get::<_,bool>(0)).map_err(backend)? {
        conn.execute_batch("DROP TRIGGER IF EXISTS trg_bnk_connection_cdc_ins;
            DROP TRIGGER IF EXISTS trg_bnk_connection_cdc_upd;
            DROP TRIGGER IF EXISTS trg_bnk_connection_cdc_del;").map_err(backend)?;
    }
    super::schema_upgrade::install_cdc_if_enabled(
        conn,
        [
            "bnk_connection",
            "procurement_contract",
            "procurement_event_log",
            "treasury_shield_incident",
        ],
    )
    .map_err(backend)?;
    super::schema_upgrade::rename_prefixed_column(conn, "auth_jti_seen", "sibling_policy_epoch")
        .map_err(backend)?;
    let authority:bool=conn.query_row("SELECT EXISTS(SELECT 1 FROM pragma_table_info('ru_tks_demand') WHERE name='fns_authority_code')",[],|row|row.get(0)).map_err(backend)?;
    if !authority {
        conn.execute_batch("ALTER TABLE ru_tks_demand ADD COLUMN fns_authority_code TEXT CHECK(length(fns_authority_code)=4)").map_err(backend)?;
    }
    crate::edo_repo::upgrade(conn)?;
    crate::standalone_db_opener::verify_foreign_keys_barrier(conn)
}

pub(crate) mod transaction;
use super::{seller_reports, stock, stock_storage};
use crate::engines::bank::storage as bank;
use crate::engines::bfo;
use crate::engines::{archive, edo_commands as edo, ocr, ukep};
use aifina_assets::adapters::sql as assets_repo;
use aifina_bridges::sibling::deal;
use aifina_core::{OrgId, PrefixedUlid};
use aifina_stock::{LockedItem, PostingPlan, StockPostingPort};
/// Capability registry shared with direct CQRS and the native bridge.
pub fn command_ability(key: &str) -> Option<&'static str> {
    (key == ocr::INTAKE)
        .then_some("doc.primary.draft")
        .or_else(|| seller_reports::ability(key))
        .or_else(|| stock::command_ability(key))
        .or_else(|| super::sibling::command_ability(key))
        .or_else(|| bfo::ability(key))
        .or_else(|| assets_repo::command_ability(key))
        .or_else(|| archive::command_ability(key))
        .or_else(|| super::primary_docs::command_ability(key))
        .or_else(|| ukep::command_ability(key))
        .or_else(|| edo::command_ability(key))
        .or_else(|| bank::command_ability(key))
        .or_else(|| crate::engines::tks::submission_orchestrator::command_ability(key))
}
/// Semantic views served by this transaction adapter.
pub fn query_ability(key: &str) -> Option<&'static str> {
    (key == ocr::GET)
        .then_some("doc.primary.read")
        .or_else(|| {
            (matches!(
                key,
                stock::BALANCE
                    | super::stock_traceability::GET
                    | aifina_config_trade::stocktake::GET
            ))
            .then_some("inventory.stock.read")
        })
        .or_else(|| (key == seller_reports::GET).then_some("sellers.report.read"))
        .or_else(|| super::sibling::query_ability(key))
        .or_else(|| (key == bfo::VIEW).then_some("tax.calculation.run"))
        .or_else(|| assets_repo::query_ability(key))
        .or_else(|| (key == archive::MANIFEST).then_some(archive::EXPORT))
        .or_else(|| aifina_docs::storage::query_ability(key))
        .or_else(|| ukep::query_ability(key))
        .or_else(|| edo::query_ability(key))
        .or_else(|| bank::query_ability(key))
        .or_else(|| crate::engines::tks::submission_orchestrator::query_ability(key))
}

use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
pub use aifina_tax::adapters::dispatch::authorize;
use aifina_tax::adapters::storage::failure;
pub use bank::check_receipt;
use futures_util::FutureExt;
use serde_json::{Value, json};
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
    let mut tx = transaction::Transaction(conn);
    let result = if seller_reports::ability(key).is_some() {
        immediate(seller_reports::command(
            &mut tx,
            ctx,
            key,
            payload,
            idempotency,
            now,
        ))?
    } else if stock::command_ability(key).is_some() {
        let run = stock::Execution {
            ctx,
            key: idempotency,
            now,
            hash: aifina_core::jcs_sha256_hex(payload).map_err(failure)?,
        };
        immediate(stock_command(&mut tx, &run, key, payload, &raw))?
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
        immediate(assets_repo::command(&mut tx, ctx, key, &raw, now))?
    } else if archive::command_ability(key).is_some() {
        immediate(archive::command(&mut tx, ctx, key, &raw, now, false))?
    } else if key == ocr::INTAKE {
        immediate(ocr::storage::save(&mut tx, ctx, &raw, now))?
    } else if super::primary_docs::command_ability(key).is_some() {
        super::primary_docs::command(conn, ctx, key, &raw, idempotency, now)
            .now_or_never()
            .ok_or_else(|| failure("SQLite command yielded"))??
    } else if ukep::command_ability(key).is_some() {
        super::ukep_mchd::command(conn, ctx, key, payload, now)?
    } else if edo::command_ability(key).is_some() {
        immediate(edo::enqueue(&mut tx, ctx, key, payload, idempotency))?
    } else if bank::command_ability(key).is_some() {
        immediate(bank::enqueue(&mut tx, ctx, key, &raw, idempotency, now))?
    } else {
        crate::engines::tks::submission_orchestrator::command(
            &mut tx,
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
    tx: &mut impl crate::engines::bank::statement::StatementStore,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
    now: i64,
    local: bool,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    authorize(ctx, query_ability(key), local)?;
    if key == seller_reports::GET {
        return seller_reports::query(tx, ctx, filters, now).await;
    }
    if key == super::stock_traceability::GET {
        verify_org(tx, ctx).await?;
        let id = trade::identity(filters["sgtin"].as_str().unwrap_or_default())?;
        let r=one(tx,"SELECT u.kiz_state,u.withdrawal_sla_date,u.cost_lot_id,u.warehouse_id,l.root_lot_id,b.id AS batch_id,b.rnpt FROM inv_marking_unit u JOIN inv_cost_lot_state l ON l.org_id=u.org_id AND l.id=u.cost_lot_id LEFT JOIN inv_customs_batch b ON b.org_id=l.org_id AND b.root_lot_id=l.root_lot_id WHERE u.org_id=$1 AND u.kiz_sgtin=$2",vec![ctx.org_id.as_str().into(),id.into()]).await?;
        return Ok(aifina_ports::QueryPage {
            data: json!({"state":r["kiz_state"],"deadline":r.get("withdrawal_sla_date"),"warehouseId":r["warehouse_id"],"lotId":r["cost_lot_id"],"rootLotId":r["root_lot_id"],"batchId":r.get("batch_id"),"rnpt":r.get("rnpt")}),
            next_cursor: None,
        });
    }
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
        return crate::engines::primary_print::query(tx, ctx, key, filters["id"].as_str(), now)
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
        crate::engines::tks::submission_orchestrator::query(tx, ctx, key, &raw, now, payload_hex)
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
        .ok_or_else(|| failure("SQLite transaction operation yielded"))?
}
use super::periods::routing::SqlitePeriodRoutingRepo as RoutingRepo;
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

use super::{
    hitl::invalid,
    stock_reconciliation::conflict,
    stock_reconciliation_rows::Result as TraceResult,
    stock_storage::one,
    stock_traceability_rows::{self as trace_rows, Source},
};
use crate::engines::trade_traceability::{self as trade, Profile};
use aifina_core::Money;
use aifina_tax::adapters::dispatch::verify_org;
use stock::{Execution, StockWriter};

/// Post one warehouse command and its source-line receipt on either transaction adapter.
pub async fn stock_command<T: StockWriter>(
    db: &mut T,
    run: &Execution<'_>,
    key: &str,
    payload: &Value,
    raw: &str,
) -> TraceResult<String> {
    let ctx = run.ctx;
    let org = &ctx.org_id;
    let source = payload
        .pointer("/traceability/lineId")
        .zip(payload.get("basisId"))
        .map(|(line, doc)| {
            let seed = canonicalize_jcs_string(&(org, key, doc, line)).map_err(invalid)?;
            use crate::licensing::SqliteEntitlementStore;
            PrefixedUlid::parse(&SqliteEntitlementStore::deterministic_ulid("evt", &seed))
                .map_err(invalid)
        })
        .transpose()?;
    if let Some(id) = &source {
        verify_org(db, ctx).await?;
        db.lock(org.as_str(), "inventory.stock").await?;
        let sql = "SELECT payload_jcs FROM sys_outbox WHERE org_id=$1 AND event_id=$2 AND topic='StockTracePosted'";
        let args = vec![org.as_str().into(), id.as_str().into()];
        if let Some(row) = db.rows(sql, args).await?.first() {
            let saved: Value = serde_json::from_str(&row["payload_jcs"]).map_err(invalid)?;
            if saved["hash"] != run.hash {
                return Err(conflict("source line already posted with different facts"));
            }
            return canonicalize_jcs_string(&saved["receipt"]).map_err(invalid);
        }
    }
    let posted = stock::post(db, run, key, raw).await?;
    db.adjust(run, &posted).await?;
    let result = posted.finish(db, org, run.now).await?;
    if let Some(id) = source {
        let receipt: Value = serde_json::from_str(&result).map_err(invalid)?;
        let data = json!({"hash":run.hash,"receipt":receipt});
        trace_rows::event(db, run, &id, "StockTracePosted", &data).await?;
    }
    Ok(result)
}
impl Source {
    pub(super) async fn journal(
        &self,
        db: &mut impl StockWriter,
        run: &Execution<'_>,
        plan: &PostingPlan,
        p: &Profile,
    ) -> TraceResult<()> {
        let mut costs = plan.consumptions.iter().map(|c| c.released.cost);
        let amount = costs
            .try_fold(Money::zero(self.net.currency), Money::checked_add)
            .map_err(invalid)?;
        let zero = Money::zero(amount.currency);
        let mut entries = Vec::new();
        for (index, book) in ["RSBU", "MGMT"].into_iter().enumerate() {
            let mut lines = Vec::new();
            for (role, side) in p.transfer_roles()?.into_iter().zip(["debit", "credit"]) {
                let row=one(db,"SELECT v.id FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id WHERE a.org_id=$1 AND a.code=$2 AND a.book_scope=$3 AND a.currency=$4 AND v.valid_from<=$5 AND (v.valid_to IS NULL OR v.valid_to>$5) AND v.recorded_at<=$6 AND (v.superseded_at IS NULL OR v.superseded_at>$6)",
                    vec![run.ctx.org_id.as_str().into(),role[index].as_str().into(),book.into(),amount.currency.as_str().into(),self.date.to_string().into(),run.now.into()]).await?;
                lines.push(json!({"leg":{"accountVersionId":row["id"],"side":side,"amount":amount,"baseAmount":amount},"nuAmount":zero,"qtyMicro":"0"}));
            }
            entries.push(json!({"bookCode":book,"lines":lines,"pairs":[{"debitLineNo":1,"creditLineNo":2,"baseAmount":amount,"nuAmount":zero}]}));
        }
        let group = json!({"documentId":self.doc,"economicDate":self.date,"docSignedOn":self.date,"occurredOn":self.date,"functionalCurrency":amount.currency,"reconBridgeCode":"IDENTICAL","entries":entries});
        db.transfer_journal(run, serde_json::from_value(group).map_err(invalid)?)
            .await
    }
}
