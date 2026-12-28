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
    sql.push_str(include_str!(concat!(env!("OUT_DIR"), "/custody_blob.sql")));
    sql.push_str(
        &aifina_schema_gen::primary_doc_tables::upgrade_sql(false)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?,
    );
    sql.push_str(&super::ru_tks::migration().map_err(|e| SqliteOpenError::Backend(e.to_string()))?);
    sql.push_str(
        &aifina_schema_gen::archive_tables::upgrade_sql(false)
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?,
    );
    // Additive columns and the acquiring rebuild come first: both rebuilds replay the
    // full bank DDL, whose indexes already name the newest columns.
    payment_upgrade::bank_columns(conn).map_err(backend)?;
    crate::treasury::upgrade_acquiring(conn).map_err(backend)?;
    payment_upgrade::rebuild(conn)?;
    sql.push_str(crate::treasury::MIGRATION);
    // Forward migrations kept outside the published bank.sql baseline artifact.
    sql.push_str(
        "CREATE TABLE IF NOT EXISTS bnk_draft_handoff_state (
    org_id TEXT PRIMARY KEY COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    state_jcs TEXT NOT NULL COLLATE BINARY CHECK (json_valid(state_jcs) = 1),
    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT
) STRICT;
CREATE TABLE IF NOT EXISTS bnk_statement_tx_source (
    org_id TEXT NOT NULL COLLATE BINARY CHECK (length(org_id) BETWEEN 30 AND 31),
    tx_id TEXT NOT NULL COLLATE BINARY CHECK (length(tx_id) BETWEEN 30 AND 31),
    revision INTEGER NOT NULL CHECK (revision >= 1),
    sources_jcs TEXT NOT NULL COLLATE BINARY CHECK (json_valid(sources_jcs) = 1),
    PRIMARY KEY (org_id, tx_id),
    FOREIGN KEY (org_id, tx_id) REFERENCES bnk_statement_tx (org_id, id) ON DELETE RESTRICT
) STRICT;\n",
    );
    conn.execute_batch(&sql).map_err(backend)?;
    super::schema_upgrade::install_cdc_if_enabled(
        conn,
        [
            "bnk_connection",
            "bnk_sync_job",
            "doc_primary_cash",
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
pub mod dispatch;
mod handoff;
pub mod logistics_variance;
pub mod tax_deadline;
pub use dispatch::command_ability;
use dispatch::{Dispatch, Host};
/// Semantic views served by this transaction adapter.
pub fn query_ability(key: &str) -> Option<&'static str> {
    (matches!(
        key,
        ocr::GET | ocr::GET_ATTEMPT | ocr::GET_VERIFIED_DRAFT | ocr::GET_PAIR_RESOLUTION
    ))
    .then_some("doc.primary.read")
    .or_else(|| {
        (matches!(
            key,
            stock::BALANCE
                | super::stock_views::BALANCES
                | super::stock_views::LOT_MOVES
                | super::stock_traceability::GET
                | aifina_config_trade::stocktake::GET
                | aifina_config_trade::stocktake::LIST
        ))
        .then_some("inventory.stock.read")
    })
    .or_else(|| (key == super::stock_views::ASSETS_EXPLAIN).then_some("assets.card.read"))
    .or_else(|| {
        matches!(key, seller_reports::GET | seller_reports::LIST).then_some("sellers.report.read")
    })
    .or_else(|| super::sibling::query_ability(key))
    .or_else(|| (key == bfo::VIEW).then_some("tax.calculation.run"))
    .or_else(|| (key == tax_deadline::VIEW).then_some(tax_deadline::ABILITY))
    .or_else(|| (key == logistics_variance::VIEW).then_some(logistics_variance::ABILITY))
    .or_else(|| assets_repo::query_ability(key))
    .or_else(|| (key == archive::MANIFEST).then_some(archive::EXPORT))
    .or_else(|| handoff::query_ability(key))
    .or_else(|| aifina_docs::storage::query_ability(key))
    .or_else(|| ukep::query_ability(key))
    .or_else(|| edo::query_ability(key))
    .or_else(|| bank::query_ability(key))
    .or_else(|| crate::engines::tks::submission_orchestrator::query_ability(key))
}

pub use bank::check_receipt;
use futures_util::FutureExt;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use serde_json::{Value, json};
pub use aifina_tax::adapters::dispatch::authorize;
use aifina_tax::adapters::storage::failure;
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
    let mut tx = transaction::Transaction(conn);
    let result = match immediate(dispatch::command_in_tx(
        &mut tx,
        ctx,
        key,
        payload,
        idempotency,
        now,
        Host::Standalone,
    ))? {
        Dispatch::Complete(receipt) => receipt,
        Dispatch::Deal => {
            let mut repo = super::metadata::Repository {
                conn,
                ctx,
                now,
                sandbox: false,
            };
            super::sibling::deals::create(&mut repo, ctx, payload, idempotency, now)
                .now_or_never()
                .ok_or_else(|| failure("SQLite deal write yielded"))??
        }
        Dispatch::Filing(raw) => super::ru_tks::bfo::command(conn, ctx, key, &raw, now)?,
        Dispatch::Primary(raw) => {
            super::primary_docs::command(conn, ctx, key, &raw, idempotency, now)
                .now_or_never()
                .ok_or_else(|| failure("SQLite command yielded"))??
        }
        Dispatch::Signature => super::ukep_mchd::command(conn, ctx, key, payload, now)?,
    };
    let item: Value = serde_json::from_str(&result).map_err(failure)?;
    let aggregate_id = item["aggregateId"]
        .as_str()
        .or_else(|| item["receiptId"].as_str())
        .or_else(|| item["attemptId"].as_str())
        .or_else(|| item["intentKey"].as_str())
        .or_else(|| item["reviewId"].as_str());
    conn.execute(
        include_str!("../../../sql/queries/metadata/enqueue_effect.sql"),
        rusqlite::params![
            ctx.org_id.as_str(),
            ctx.correlation_id.as_str(),
            now,
            idempotency,
            key,
            aggregate_id,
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
    if let Some(ability) = aifina_ports::ports::payroll::query_ability(key) {
        authorize(ctx, Some(ability), true)?;
        return super::payroll::reads::query(conn, ctx, key, filters, now);
    }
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
    if key == "ru.tks.export" {
        authorize(ctx, Some("report.export.download"), local)?;
    }
    if key == seller_reports::GET {
        return seller_reports::query(tx, ctx, filters, now).await;
    }
    if key == seller_reports::LIST {
        return seller_reports::list(tx, ctx, filters, now).await;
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
    if key == super::stock_views::BALANCES {
        return super::stock_views::balances(tx, ctx, filters).await;
    }
    if key == super::stock_views::LOT_MOVES {
        return super::stock_views::lot_moves(tx, ctx, filters).await;
    }
    if key == super::stock_views::ASSETS_EXPLAIN {
        return super::stock_views::assets_explain(tx, ctx, filters).await;
    }
    if key == aifina_config_trade::stocktake::GET {
        return super::stock_reconciliation::query(tx, ctx, filters).await;
    }
    if key == aifina_config_trade::stocktake::LIST {
        return super::stock_reconciliation::list(tx, ctx, filters).await;
    }
    if key == super::catering::DELTA {
        return super::catering::decision(tx, ctx, filters).await;
    }
    if key == super::catering::STATUS {
        return super::catering::doc_status(tx, ctx, filters).await;
    }
    if matches!(
        key,
        deal::LIST
            | deal::LIST_V1
            | deal::GET
            | deal::GRID_WINDOW_VIEW
            | deal::FORM_PREVIEW_VIEW
            | deal::BIND
            | deal::LINK_STATUS
    ) {
        return super::sibling::deals::query(tx, ctx, key, filters, now).await;
    }
    if key == bfo::VIEW {
        return bfo::query(tx, ctx, &canonicalize_jcs_string(filters).map_err(failure)?).await;
    }
    if key == tax_deadline::VIEW {
        return tax_deadline::query(tx, ctx).await;
    }
    if key == logistics_variance::VIEW {
        return logistics_variance::query(tx, ctx, filters).await;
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
    if key == ocr::GET_ATTEMPT {
        return ocr::attempt_binding::query_attempt(tx, ctx, filters, local).await;
    }
    if key == ocr::GET_VERIFIED_DRAFT {
        return ocr::verified_fields::query_snapshot(tx, ctx, filters, local).await;
    }
    if key == ocr::GET_PAIR_RESOLUTION {
        return ocr::pair_resolution::query_pair_resolution(tx, ctx, filters, local).await;
    }
    if handoff::query_ability(key).is_some() {
        return handoff::query(tx, ctx, filters).await;
    }
    if aifina_docs::storage::query_ability(key).is_some() {
        let mut page =
            crate::engines::primary_print::query(tx, ctx, key, filters["id"].as_str(), now).await?;
        if local
            && key == "docs.workbench.journal"
            && page.data["journalEntryId"].is_string()
            && page.data.get("cmdReceiptId").is_none()
            && let Some(doc_id) = filters["id"].as_str()
            && let Some(receipt_id) = lookup_sqlite_post_receipt(tx, ctx, doc_id).await?
            && let Some(obj) = page.data.as_object_mut()
        {
            obj.insert("cmdReceiptId".into(), json!(receipt_id));
        }
        return Ok(page);
    }
    if ukep::query_ability(key).is_some() {
        return ukep::query(tx, ctx, key, filters, now).await;
    }
    if edo::query_ability(key).is_some() {
        return match key {
            edo::DELIVERIES => edo::deliveries(tx, ctx, filters).await,
            crate::engines::edo_history::HISTORY => {
                crate::engines::edo_history::reconstruct(tx, ctx, filters).await
            }
            _ => edo::envelopes(tx, ctx).await,
        };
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

/// Look up the durable posting command receipt ID for a visible posted document on SQLite hosts.
/// Checks standalone `local_cmd_receipt` first, then server-mode `cmd_receipt`, returning `None`
/// when neither table exists or no completed posting receipt matches `(org_id, doc_id)`.
async fn lookup_sqlite_post_receipt(
    tx: &mut impl aifina_tax::ports::TaxStorePort,
    ctx: &TenantCtx,
    doc_id: &str,
) -> Result<Option<String>, ProblemDetails> {
    let Ok(parsed_doc_id) = aifina_core::DocumentId::parse(doc_id) else {
        return Ok(None);
    };
    let tables = tx
        .rows(
            "SELECT name FROM sqlite_schema WHERE type='table' AND name IN ('local_cmd_receipt', 'cmd_receipt')",
            vec![],
        )
        .await?;
    let has_local = tables
        .iter()
        .any(|r| r.get("name").map(String::as_str) == Some("local_cmd_receipt"));
    let has_server = tables
        .iter()
        .any(|r| r.get("name").map(String::as_str) == Some("cmd_receipt"));
    let mut rows = if has_local {
        tx.rows(
            "SELECT cmd_receipt_id AS id FROM local_cmd_receipt \
             WHERE org_id = $1 AND aggregate_id = $2 AND command_type = 'docs.post_primary' \
             ORDER BY committed_at_utc_ms DESC, cmd_receipt_id DESC LIMIT 1",
            vec![ctx.org_id.as_str().into(), parsed_doc_id.as_str().into()],
        )
        .await?
    } else {
        vec![]
    };
    if rows.is_empty() && has_server {
        rows = tx
            .rows(
                "SELECT id FROM cmd_receipt \
                 WHERE org_id = $1 \
                   AND command_type IN ('POST /api/v1/docs/primary/{docId}/post', 'docs.post_primary') \
                   AND status = 'COMPLETED' \
                   AND status_code = 200 \
                   AND result_json IS NOT NULL \
                   AND COALESCE(json_extract(result_json, '$.data.aggregateId'), json_extract(result_json, '$.aggregateId')) = $2 \
                 ORDER BY updated_at DESC, id DESC LIMIT 1",
                vec![ctx.org_id.as_str().into(), parsed_doc_id.as_str().into()],
            )
            .await?;
    }
    if !has_local && !has_server {
        return Ok(None);
    }
    Ok(rows
        .first()
        .and_then(|r| r.get("id"))
        .and_then(|raw| aifina_core::CommandReceiptId::parse(raw).ok())
        .map(|id| id.to_string()))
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
use stock::{Execution, StockWriter};
use aifina_tax::adapters::dispatch::verify_org;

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

#[cfg(test)]
mod post_receipt_lookup_tests {
    use super::*;
    use aifina_core::{ActorId, ActorKind, CommandReceiptId, DocumentId, SessionId, TenantId};

    fn test_ctx(org_id: OrgId) -> TenantCtx {
        TenantCtx {
            tenant_id: TenantId::generate(),
            org_id,
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            correlation_id: CommandReceiptId::generate(),
            policy_epoch: 1,
            staff_epoch: 1,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        }
    }

    #[tokio::test]
    async fn sqlite_post_receipt_lookup_covers_local_server_and_scope_isolation()
    -> Result<(), Box<dyn std::error::Error>> {
        let org_a = OrgId::generate();
        let org_b = OrgId::generate();
        let doc_a = DocumentId::generate();
        let receipt_local = CommandReceiptId::generate();
        let receipt_server = CommandReceiptId::generate();
        let ctx_a = test_ctx(org_a.clone());
        let ctx_b = test_ctx(org_b.clone());

        // 1. Neither receipt table exists -> None.
        let conn = Connection::open_in_memory()?;
        assert_eq!(
            lookup_sqlite_post_receipt(
                &mut transaction::Transaction(&conn),
                &ctx_a,
                doc_a.as_str()
            )
            .await?,
            None
        );

        // 2. Standalone local_cmd_receipt -> resolves org_a/doc_a, hides from org_b and other cmds.
        conn.execute_batch(
            "CREATE TABLE local_cmd_receipt (
                org_id TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                cmd_receipt_id TEXT NOT NULL,
                aggregate_id TEXT NOT NULL,
                command_type TEXT NOT NULL,
                committed_at_utc_ms INTEGER NOT NULL
            ) STRICT;",
        )?;
        conn.execute(
            "INSERT INTO local_cmd_receipt VALUES (?1, 'k-create', ?2, ?3, 'docs.create_primary', 100)",
            rusqlite::params![org_a.as_str(), CommandReceiptId::generate().as_str(), doc_a.as_str()],
        )?;
        conn.execute(
            "INSERT INTO local_cmd_receipt VALUES (?1, 'k-post', ?2, ?3, 'docs.post_primary', 200)",
            rusqlite::params![org_a.as_str(), receipt_local.as_str(), doc_a.as_str()],
        )?;
        assert_eq!(
            lookup_sqlite_post_receipt(
                &mut transaction::Transaction(&conn),
                &ctx_a,
                doc_a.as_str()
            )
            .await?,
            Some(receipt_local.to_string())
        );
        assert_eq!(
            lookup_sqlite_post_receipt(
                &mut transaction::Transaction(&conn),
                &ctx_b,
                doc_a.as_str()
            )
            .await?,
            None
        );

        // 3. Server-mode cmd_receipt -> resolves COMPLETED 200 row, hides non-COMPLETED & foreign org.
        let srv = Connection::open_in_memory()?;
        srv.execute_batch(
            "CREATE TABLE cmd_receipt (
                id TEXT NOT NULL,
                org_id TEXT NOT NULL,
                command_type TEXT NOT NULL,
                status TEXT NOT NULL,
                status_code INTEGER,
                result_json TEXT,
                updated_at INTEGER NOT NULL
            ) STRICT;",
        )?;
        srv.execute(
            "INSERT INTO cmd_receipt VALUES (?1, ?2, 'POST /api/v1/docs/primary/{docId}/post', 'IN_PROGRESS', NULL, NULL, 300)",
            rusqlite::params![CommandReceiptId::generate().as_str(), org_a.as_str()],
        )?;
        srv.execute(
            "INSERT INTO cmd_receipt VALUES (?1, ?2, 'POST /api/v1/docs/primary/{docId}/post', 'COMPLETED', 200, ?3, 250)",
            rusqlite::params![
                receipt_server.as_str(),
                org_a.as_str(),
                json!({"data": {"aggregateId": doc_a.as_str()}}).to_string()
            ],
        )?;
        assert_eq!(
            lookup_sqlite_post_receipt(&mut transaction::Transaction(&srv), &ctx_a, doc_a.as_str())
                .await?,
            Some(receipt_server.to_string())
        );
        assert_eq!(
            lookup_sqlite_post_receipt(&mut transaction::Transaction(&srv), &ctx_b, doc_a.as_str())
                .await?,
            None
        );

        // 4. Both tables present with empty local_cmd_receipt -> falls through to cmd_receipt.
        srv.execute_batch(
            "CREATE TABLE local_cmd_receipt (
                org_id TEXT NOT NULL,
                idempotency_key TEXT NOT NULL,
                cmd_receipt_id TEXT NOT NULL,
                aggregate_id TEXT NOT NULL,
                command_type TEXT NOT NULL,
                committed_at_utc_ms INTEGER NOT NULL
            ) STRICT;",
        )?;
        assert_eq!(
            lookup_sqlite_post_receipt(&mut transaction::Transaction(&srv), &ctx_a, doc_a.as_str())
                .await?,
            Some(receipt_server.to_string())
        );
        Ok(())
    }
}
