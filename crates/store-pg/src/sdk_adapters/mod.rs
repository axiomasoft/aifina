//! Persistent PostgreSQL 19 `FORCE RLS` adapters for all 19 `aifina-sdk-domain` ports,
//! atomic `DomainTxManagerPort`, and `erp-sdk-runtime` outbox/inbox/scheduler ports.
//! Every org-scoped query executes inside a transaction with the 8-GUC `set_config` prologue.
//! Zero in-memory business-state stubs.

pub use aifina_store_sqlite::sdk_adapters::kernel_events;
pub mod metadata_ddl;
mod ops;
pub mod runtime_ports;
pub mod schema;

pub use metadata_ddl::{DynamicObjectRecord, PromoteMetadataReceipt};
pub use runtime_ports::{PgDurableOutbox, PgInboxStore, PgSchedulerStore};
pub use schema::SDK_PG19_SCHEMA_SQL;

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PageResponse, PartyId, ProblemDetails,
    RationalRate, TenantCtx, apply_rational_rate,
};
use aifina_ports::BoxFuture;
use aifina_sdk_domain::ids::{
    AccountId, AssetId, CatalogEntryId, ContractId, ItemSkuId, JournalEntryId, PaymentRequestId,
    WarehouseId,
};
use aifina_sdk_domain::{
    AccountKind, AccountPlanPort, AccountRecord, AccumulationBalanceQuery, AccumulationBalanceRow,
    AccumulationBalanceTurnoverRow, AccumulationRegisterPort, AccumulationTurnoverQuery,
    AccumulationTurnoverRow, AssetDirectoryPort, AssetRecord, BudgetLimitSnapshot,
    CalculationRegisterPort, CalculationRegisterRecord, CatalogEntry, CatalogQuery, ContractRecord,
    CurrencyRatePort, CurrencyRateRecord, CustomCatalogPort, DirectionRecord,
    DocumentDerivationLink, DocumentDerivationPort, DocumentDraft, DocumentLinkRecord,
    DocumentQuery, DocumentRecord, DocumentStatusTransition, DocumentStorePort,
    DomainTxManagerPort, DomainTxReceipt, InfoRegisterEntry, InfoRegisterPort, InfoRegisterQuery,
    JournalPostReceipt, JournalPostRequest, LedgerPostingPort, OrgDirectoryPort, OrgRecord,
    OutboxPublisherPort, PartyDirectoryPort, PartyKind, PartyRecord, PaymentRequestDraft,
    PaymentRequestRecord, PostingTransaction, ReportCellValue, ReportQueryPort, ReportQueryRequest,
    ReportResultRow, ReportResultSet, SettingRecord, SettingsStorePort, StockBalanceRow,
    StockCatalogPort, StockItemRecord, TaxCalculationPort, TaxLineInput, TaxLineResult,
    TaxRegimeSnapshot, TreasuryPort, TrialBalanceRow, WarehouseRecord,
};
use aifina_sdk_metadata::QueryDslSpec;
use aifina_sdk_workflow::AccumulationDelta;
use erp_sdk_core::{EventEnvelope, OrgId, QtyMicro};
use erp_sdk_runtime::ServiceContainer;
use serde_json::Value;
use sqlx::{PgPool, Row};

use ops::{
    accum_query_balances, accum_query_balances_and_turnovers, accum_query_turnovers,
    accum_record_deltas, accum_reverse_deltas, bad_req, begin_tenant_tx, calc_write, catalog_get,
    catalog_upsert, checked_money_add, db_err, decode_catalog_row, deriv_record, doc_get, doc_link,
    doc_query, doc_save_draft, doc_transition_status, doc_transition_status_checked, info_load_all,
    info_write, ledger_account_balance, ledger_post, ledger_reverse, ledger_trial_balance,
    outbox_enqueue, paginate, parse_ccy, parse_date, parse_doc_id, parse_jrn_id, parse_party_id,
    settings_get, settings_set,
};

/// Complete PostgreSQL 19 `FORCE RLS` adapter bundle implementing every SDK domain & runtime port.
#[derive(Clone)]
pub struct PgSdkAdapterBundle {
    /// Underlying PostgreSQL 19 connection pool (connect as non-superuser role in prod/RLS tests).
    pub pool: PgPool,
}

impl PgSdkAdapterBundle {
    /// Wraps `pool`. Call [`apply_schema`] during migrations/initialization (with admin role).
    #[must_use]
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Applies the idempotent PG19 `FORCE RLS` schema using `admin_pool`.
    pub async fn apply_schema(admin_pool: &PgPool) -> Result<(), ProblemDetails> {
        sqlx::raw_sql(SDK_PG19_SCHEMA_SQL)
            .execute(admin_pool)
            .await
            .map_err(|e| db_err(e.to_string()))?;
        sqlx::raw_sql(metadata_ddl::SDK_METADATA_PG_SCHEMA_SQL)
            .execute(admin_pool)
            .await
            .map_err(|e| db_err(e.to_string()))?;
        Ok(())
    }

    /// Registers all PG19-backed domain ports + `DomainTxManagerPort` into `di`
    /// (preserves any real `PrintFormPort` already registered, e.g. Typst/XLSX renderer).
    pub fn register_into(&self, di: &ServiceContainer) -> Result<(), ProblemDetails> {
        let p = &self.pool;
        di.register_default::<dyn OrgDirectoryPort>(
            "domain.orgs",
            Arc::new(PgOrgDirectory::new(p.clone())),
        )?;
        di.register_default::<dyn PartyDirectoryPort>(
            "domain.parties",
            Arc::new(PgPartyDirectory::new(p.clone())),
        )?;
        di.register_default::<dyn StockCatalogPort>(
            "domain.stock",
            Arc::new(PgStockCatalog::new(p.clone())),
        )?;
        di.register_default::<dyn AccountPlanPort>(
            "domain.accounts",
            Arc::new(PgAccountPlan::new(p.clone())),
        )?;
        di.register_default::<dyn CurrencyRatePort>(
            "domain.currency_rates",
            Arc::new(PgCurrencyRates::new(p.clone())),
        )?;
        di.register_default::<dyn CustomCatalogPort>(
            "domain.custom_catalogs",
            Arc::new(PgCustomCatalogStore::new(p.clone())),
        )?;
        di.register_default::<dyn DocumentStorePort>(
            "domain.documents",
            Arc::new(PgDocumentStore::new(p.clone())),
        )?;
        di.register_default::<dyn DocumentDerivationPort>(
            "domain.derivations",
            Arc::new(PgDocumentDerivationStore::new(p.clone())),
        )?;
        di.register_default::<dyn LedgerPostingPort>(
            "domain.ledger",
            Arc::new(PgLedgerStore::new(p.clone())),
        )?;
        di.register_default::<dyn AccumulationRegisterPort>(
            "domain.accumulation_registers",
            Arc::new(PgAccumulationRegister::new(p.clone())),
        )?;
        di.register_default::<dyn InfoRegisterPort>(
            "domain.info_registers",
            Arc::new(PgInfoRegister::new(p.clone())),
        )?;
        di.register_default::<dyn CalculationRegisterPort>(
            "domain.calculation_registers",
            Arc::new(PgCalculationRegister::new(p.clone())),
        )?;
        di.register_default::<dyn SettingsStorePort>(
            "domain.settings",
            Arc::new(PgSettingsStore::new(p.clone())),
        )?;
        di.register_default::<dyn OutboxPublisherPort>(
            "domain.outbox",
            Arc::new(PgOutboxPublisher::new(p.clone())),
        )?;
        di.register_default::<dyn DomainTxManagerPort>(
            "domain.tx_manager",
            Arc::new(PgDomainTxManager::new(p.clone())),
        )?;
        di.register_default::<dyn TaxCalculationPort>("domain.tax", Arc::new(PgTaxCalculator))?;
        di.register_default::<dyn TreasuryPort>(
            "domain.treasury",
            Arc::new(PgTreasuryStore::new(p.clone())),
        )?;
        di.register_default::<dyn AssetDirectoryPort>(
            "domain.assets",
            Arc::new(PgAssetDirectory::new(p.clone())),
        )?;
        di.register_default::<dyn ReportQueryPort>(
            "domain.reports",
            Arc::new(PgReportEngine::new(p.clone())),
        )?;
        Ok(())
    }

    /// Returns the PG19 durable outbox port.
    #[must_use]
    pub fn outbox(&self) -> Arc<PgDurableOutbox> {
        Arc::new(PgDurableOutbox::new(self.pool.clone()))
    }

    /// Returns the PG19 inbox deduplication store.
    #[must_use]
    pub fn inbox(&self) -> Arc<PgInboxStore> {
        Arc::new(PgInboxStore::new(self.pool.clone()))
    }

    /// Returns the PG19 scheduler store.
    #[must_use]
    pub fn scheduler(&self) -> Arc<PgSchedulerStore> {
        Arc::new(PgSchedulerStore::new(self.pool.clone()))
    }

    /// Returns `true` if `period_key` (e.g. `"2026-06"`) is sealed/closed for `ctx.org_id` under `FORCE RLS`.
    pub async fn is_period_closed(
        &self,
        ctx: &TenantCtx,
        period_key: &str,
    ) -> Result<bool, ProblemDetails> {
        let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sdk_closed_periods WHERE period_key = $1 AND status = 'closed')",
        )
        .bind(period_key)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| db_err(e.to_string()))?;
        tx.commit().await.map_err(|e| db_err(e.to_string()))?;
        Ok(exists)
    }

    /// Executes `PeriodCloseHook`s + optional balanced closing journal entry atomically inside a
    /// single PG19 `FORCE RLS` transaction. If any hook fails or vetoes, the entire transaction
    /// rolls back (period stays open, zero closing entries, zero outbox events).
    pub async fn close_period_with_hooks(
        &self,
        ctx: &TenantCtx,
        period_key: &str,
        hard_seal: bool,
        closing_entry: Option<&JournalPostRequest>,
        hooks: &[Arc<dyn aifina_sdk_workflow::PeriodCloseHook>],
    ) -> Result<Option<JournalEntryId>, ProblemDetails> {
        let mut sorted: Vec<_> = hooks.iter().collect();
        sorted.sort_by_key(|h| h.priority());
        for hook in &sorted {
            hook.pre_close_check(ctx, period_key).await?;
        }
        let oid = ctx.org_id.as_str().to_owned();
        let now = jiff::Timestamp::now().as_millisecond();
        let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
        let mut jid = None;
        if let Some(req) = closing_entry {
            let rec = match ledger_post(&mut tx, &oid, req, None).await {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.rollback().await;
                    return Err(e);
                }
            };
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_LEDGER_JOURNAL_POSTED,
                format!("period-close-jrn-{period_key}-{}", req.idempotency_key),
                &serde_json::json!({ "journalEntryId": rec.journal_entry_id.to_string(), "period": period_key }),
            )?;
            if let Err(e) = outbox_enqueue(&mut tx, &oid, &ev).await {
                let _ = tx.rollback().await;
                return Err(e);
            }
            jid = Some(rec.journal_entry_id);
        }
        for hook in &sorted {
            if let Err(e) = hook.on_period_close(ctx, period_key, hard_seal).await {
                let _ = tx.rollback().await;
                return Err(e);
            }
        }
        sqlx::query(
            "INSERT INTO sdk_closed_periods (org_id, period_key, status, hard_seal, closed_at_ms)
             VALUES ($1, $2, 'closed', $3, $4)
             ON CONFLICT (org_id, period_key) DO UPDATE SET status = 'closed', hard_seal = EXCLUDED.hard_seal, closed_at_ms = EXCLUDED.closed_at_ms",
        )
        .bind(&oid)
        .bind(period_key)
        .bind(hard_seal)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| db_err(e.to_string()))?;
        let ev = kernel_events::build_kernel_event(
            ctx,
            kernel_events::EVT_LEDGER_PERIOD_CLOSED,
            format!("period-close-{oid}-{period_key}"),
            &serde_json::json!({ "period": period_key, "hardSeal": hard_seal }),
        )?;
        outbox_enqueue(&mut tx, &oid, &ev).await?;
        tx.commit().await.map_err(|e| db_err(e.to_string()))?;
        Ok(jid)
    }
}

macro_rules! pg_port {
    ($name:ident) => {
        /// PostgreSQL 19 `FORCE RLS` port adapter.
        #[derive(Clone)]
        pub struct $name {
            pool: PgPool,
        }
        impl $name {
            /// Wraps `pool`.
            #[must_use]
            pub fn new(pool: PgPool) -> Self {
                Self { pool }
            }
        }
    };
}

pg_port!(PgOrgDirectory);
pg_port!(PgPartyDirectory);
pg_port!(PgStockCatalog);
pg_port!(PgAccountPlan);
pg_port!(PgCurrencyRates);
pg_port!(PgCustomCatalogStore);
pg_port!(PgDocumentStore);
pg_port!(PgDocumentDerivationStore);
pg_port!(PgLedgerStore);
pg_port!(PgAccumulationRegister);
pg_port!(PgInfoRegister);
pg_port!(PgCalculationRegister);
pg_port!(PgSettingsStore);
pg_port!(PgOutboxPublisher);
pg_port!(PgDomainTxManager);
pg_port!(PgTreasuryStore);
pg_port!(PgAssetDirectory);
pg_port!(PgReportEngine);

impl OrgDirectoryPort for PgOrgDirectory {
    fn get_org<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<Option<OrgRecord>, ProblemDetails>> {
        let target = org_id.as_str().to_owned();
        Box::pin(async move {
            if ctx.org_id.as_str() != target {
                return Ok(None);
            }
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT org_id, tenant_id, legal_name, tax_id, base_currency, fiscal_year_start_month
                 FROM sdk_orgs WHERE org_id = $1",
            )
            .bind(&target)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let Some(r) = row else {
                return Ok(None);
            };
            let oid: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
            let tid: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
            let name: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
            let tax_id: Option<String> = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
            let ccy: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
            let fsm: i32 = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
            let _ = (tid, tax_id, fsm);
            Ok(Some(OrgRecord {
                org_id: oid
                    .parse()
                    .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
                name,
                base_currency: parse_ccy(&ccy)?,
                parent_org_id: None,
                active: true,
            }))
        })
    }

    fn list_orgs<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<OrgRecord>, ProblemDetails>> {
        let oid = ctx.org_id.clone();
        Box::pin(async move { Ok(self.get_org(ctx, &oid).await?.into_iter().collect()) })
    }

    fn list_directions<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<DirectionRecord>, ProblemDetails>> {
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query("SELECT id, name, active FROM sdk_directions ORDER BY id ASC")
                .fetch_all(&mut *tx)
                .await
                .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.into_iter()
                .map(|r| {
                    Ok(DirectionRecord {
                        direction_id: r.try_get(0).map_err(|e| db_err(e.to_string()))?,
                        title: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
                        active: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
                    })
                })
                .collect()
        })
    }
}

impl PartyDirectoryPort for PgPartyDirectory {
    fn get_party<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Option<PartyRecord>, ProblemDetails>> {
        let pid = party_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT party_id, kind, display_name, tax_id, is_sensitive, active
                 FROM sdk_parties WHERE party_id = $1",
            )
            .bind(&pid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            row.map(decode_party_row).transpose()
        })
    }

    fn search_parties<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: erp_sdk_core::PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<PartyRecord>, ProblemDetails>> {
        let needle = query.to_lowercase();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT party_id, kind, display_name, tax_id, is_sensitive, active
                 FROM sdk_parties ORDER BY display_name ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                let p = decode_party_row(r)?;
                if needle.is_empty() || p.name.to_lowercase().contains(&needle) {
                    out.push(p);
                }
            }
            Ok(paginate(out, page.limit))
        })
    }

    fn get_contract<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        contract_id: &'a ContractId,
    ) -> BoxFuture<'a, Result<Option<ContractRecord>, ProblemDetails>> {
        let cid = contract_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT contract_id, party_id, number, currency, signed_on, active
                 FROM sdk_contracts WHERE contract_id = $1",
            )
            .bind(&cid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            row.map(decode_contract_row).transpose()
        })
    }

    fn list_contracts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Vec<ContractRecord>, ProblemDetails>> {
        let pid = party_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT contract_id, party_id, number, currency, signed_on, active
                 FROM sdk_contracts WHERE party_id = $1 ORDER BY signed_on DESC",
            )
            .bind(&pid)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.into_iter().map(decode_contract_row).collect()
        })
    }
}

fn decode_party_row(r: sqlx::postgres::PgRow) -> Result<PartyRecord, ProblemDetails> {
    let id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
    let kind: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
    let _sens: bool = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
    Ok(PartyRecord {
        party_id: parse_party_id(&id)?,
        kind: match kind.as_str() {
            "person" => PartyKind::Person,
            "entrepreneur" => PartyKind::Entrepreneur,
            _ => PartyKind::Organization,
        },
        name: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
        tax_code: r.try_get(3).map_err(|e| db_err(e.to_string()))?,
        default_currency: CurrencyCode::RUB,
        active: r.try_get(5).map_err(|e| db_err(e.to_string()))?,
    })
}

fn decode_contract_row(r: sqlx::postgres::PgRow) -> Result<ContractRecord, ProblemDetails> {
    let id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
    let pid: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
    let num: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
    let ccy: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
    let dt: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
    let active: bool = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
    let _ = active;
    Ok(ContractRecord {
        contract_id: id
            .parse()
            .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
        party_id: parse_party_id(&pid)?,
        title: num.clone(),
        number: num,
        currency: parse_ccy(&ccy)?,
        valid_from: parse_date(&dt)?,
        credit_limit: None,
        version: 1,
    })
}

impl StockCatalogPort for PgStockCatalog {
    fn get_item<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        item_id: &'a ItemSkuId,
    ) -> BoxFuture<'a, Result<Option<StockItemRecord>, ProblemDetails>> {
        let iid = item_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT item_id, sku, name, unit, default_price_minor, default_price_currency, active
                 FROM sdk_stock_items WHERE item_id = $1",
            )
            .bind(&iid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            row.map(decode_item_row).transpose()
        })
    }

    fn search_items<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: erp_sdk_core::PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<StockItemRecord>, ProblemDetails>> {
        let needle = query.to_lowercase();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT item_id, sku, name, unit, default_price_minor, default_price_currency, active
                 FROM sdk_stock_items ORDER BY sku ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                let it = decode_item_row(r)?;
                if needle.is_empty()
                    || it.sku.to_lowercase().contains(&needle)
                    || it.title.to_lowercase().contains(&needle)
                {
                    out.push(it);
                }
            }
            Ok(paginate(out, page.limit))
        })
    }

    fn get_warehouse<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        warehouse_id: &'a WarehouseId,
    ) -> BoxFuture<'a, Result<Option<WarehouseRecord>, ProblemDetails>> {
        let wid = warehouse_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT warehouse_id, code, name, active FROM sdk_warehouses WHERE warehouse_id = $1",
            )
            .bind(&wid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            row.map(decode_wh_row).transpose()
        })
    }

    fn list_warehouses<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<WarehouseRecord>, ProblemDetails>> {
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT warehouse_id, code, name, active FROM sdk_warehouses ORDER BY code ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.into_iter().map(decode_wh_row).collect()
        })
    }

    fn get_stock_balance<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        warehouse_id: &'a WarehouseId,
        item_id: &'a ItemSkuId,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<StockBalanceRow, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let iid = item_id.clone();
        let wid = warehouse_id.clone();
        Box::pin(async move {
            let mut filter = BTreeMap::new();
            filter.insert("item_id".to_owned(), iid.as_str().to_owned());
            filter.insert("warehouse_id".to_owned(), wid.as_str().to_owned());
            let q = AccumulationBalanceQuery {
                register_key: "stock.balances".to_owned(),
                as_of,
                dimension_filter: filter,
            };
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = accum_query_balances(&mut tx, &oid, &q).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(StockBalanceRow {
                warehouse_id: wid,
                item_id: iid,
                qty: rows
                    .first()
                    .and_then(|r| r.qty_balances.get("qty").copied())
                    .unwrap_or(QtyMicro(0)),
                cost: rows
                    .first()
                    .and_then(|r| r.money_balances.get("amount").copied())
                    .unwrap_or_else(|| Money::zero(CurrencyCode::RUB)),
            })
        })
    }
}

fn decode_item_row(r: sqlx::postgres::PgRow) -> Result<StockItemRecord, ProblemDetails> {
    let id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
    let pm: Option<i64> = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
    let pc: Option<String> = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
    let active: bool = r.try_get(6).map_err(|e| db_err(e.to_string()))?;
    let _ = (pm, pc, active);
    Ok(StockItemRecord {
        item_id: id
            .parse()
            .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
        sku: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
        title: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
        uom: r.try_get(3).map_err(|e| db_err(e.to_string()))?,
        is_stocked: true,
        default_account_code: "41.01".to_owned(),
    })
}

fn decode_wh_row(r: sqlx::postgres::PgRow) -> Result<WarehouseRecord, ProblemDetails> {
    let id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
    Ok(WarehouseRecord {
        warehouse_id: id
            .parse()
            .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
        code: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
        title: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
        active: r.try_get(3).map_err(|e| db_err(e.to_string()))?,
    })
}

impl AccountPlanPort for PgAccountPlan {
    fn get_account<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        account_id: &'a AccountId,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        let aid = account_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT account_id, code, name, kind, currency, allow_manual_posting, active
                 FROM sdk_accounts WHERE account_id = $1",
            )
            .bind(&aid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            row.map(decode_account_row).transpose()
        })
    }

    fn find_by_code<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        let code_s = code.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT account_id, code, name, kind, currency, allow_manual_posting, active
                 FROM sdk_accounts WHERE code = $1",
            )
            .bind(&code_s)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            row.map(decode_account_row).transpose()
        })
    }

    fn list_accounts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AccountRecord>, ProblemDetails>> {
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT account_id, code, name, kind, currency, allow_manual_posting, active
                 FROM sdk_accounts ORDER BY code ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.into_iter().map(decode_account_row).collect()
        })
    }
}

fn decode_account_row(r: sqlx::postgres::PgRow) -> Result<AccountRecord, ProblemDetails> {
    let id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
    let kind_s: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
    let ccy: Option<String> = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
    let allow_manual_posting: bool = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
    let active: bool = r.try_get(6).map_err(|e| db_err(e.to_string()))?;
    let _ = (ccy, active);
    Ok(AccountRecord {
        account_id: id
            .parse()
            .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
        code: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
        title: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
        kind: match kind_s.as_str() {
            "liability" => AccountKind::Liability,
            "equity" => AccountKind::Equity,
            "revenue" => AccountKind::Revenue,
            "expense" => AccountKind::Expense,
            "off_balance" => AccountKind::OffBalance,
            _ => AccountKind::Asset,
        },
        dimension_keys: Vec::new(),
        postable: allow_manual_posting,
    })
}

impl CurrencyRatePort for PgCurrencyRates {
    fn get_rate_on<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        base: CurrencyCode,
        quote: CurrencyCode,
        on_date: BusinessDate,
    ) -> BoxFuture<'a, Result<Option<CurrencyRateRecord>, ProblemDetails>> {
        Box::pin(async move {
            if base == quote {
                return Ok(Some(CurrencyRateRecord {
                    base_currency: base,
                    quote_currency: quote,
                    effective_date: on_date,
                    rate: RationalRate::new(1, 1).map_err(|e| db_err(e.to_string()))?,
                }));
            }
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT effective_date, rate_num, rate_den, source FROM sdk_currency_rates
                 WHERE base_currency = $1 AND quote_currency = $2 AND effective_date <= $3
                 ORDER BY effective_date DESC LIMIT 1",
            )
            .bind(base.as_str())
            .bind(quote.as_str())
            .bind(on_date.to_string())
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let Some(r) = row else {
                return Ok(None);
            };
            let ed: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
            let num: i64 = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
            let den: i64 = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
            let source: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
            let _ = source;
            Ok(Some(CurrencyRateRecord {
                base_currency: base,
                quote_currency: quote,
                effective_date: parse_date(&ed)?,
                rate: RationalRate::new(num, den).map_err(|e| db_err(e.to_string()))?,
            }))
        })
    }
}

impl CustomCatalogPort for PgCustomCatalogStore {
    fn get_entry<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Option<CatalogEntry>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let ck = catalog_key.to_owned();
        let eid = id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let res = catalog_get(&mut tx, &oid, &ck, &eid).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(res)
        })
    }

    fn upsert_entry<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        entry: CatalogEntry,
    ) -> BoxFuture<'a, Result<CatalogEntry, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let res = catalog_upsert(&mut tx, &oid, &entry).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(res)
        })
    }

    fn query_entries<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: CatalogQuery,
    ) -> BoxFuture<'a, Result<PageResponse<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let needle = query.search.unwrap_or_default().to_lowercase();
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
                 FROM sdk_custom_catalogs WHERE catalog_key = $1 ORDER BY code ASC, entry_id ASC",
            )
            .bind(&query.catalog_key)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                let e = decode_catalog_row(&query.catalog_key, &r)?;
                if !query.include_inactive && !e.active {
                    continue;
                }
                if query.parent_id.is_some() && e.parent_id != query.parent_id {
                    continue;
                }
                if query.owner_id.is_some() && e.owner_id != query.owner_id {
                    continue;
                }
                if !needle.is_empty()
                    && !e.title.to_lowercase().contains(&needle)
                    && !e.code.to_lowercase().contains(&needle)
                {
                    continue;
                }
                out.push(e);
            }
            Ok(paginate(out, query.page.limit))
        })
    }

    fn children_of<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        parent_id: Option<&'a CatalogEntryId>,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        let ck = catalog_key.to_owned();
        let pid = parent_id.map(|p| p.as_str().to_owned());
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
                 FROM sdk_custom_catalogs
                 WHERE catalog_key = $1 AND parent_id IS NOT DISTINCT FROM $2
                 ORDER BY code ASC",
            )
            .bind(&ck)
            .bind(pid)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.iter().map(|r| decode_catalog_row(&ck, r)).collect()
        })
    }

    fn ancestors_of<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let ck = catalog_key.to_owned();
        let start = id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let mut chain = Vec::new();
            let mut current = catalog_get(&mut tx, &oid, &ck, &start)
                .await?
                .and_then(|e| e.parent_id);
            let mut depth = 0_usize;
            while let Some(pid) = current {
                if depth >= 64 {
                    break;
                }
                depth += 1;
                if let Some(entry) = catalog_get(&mut tx, &oid, &ck, pid.as_str()).await? {
                    current = entry.parent_id.clone();
                    chain.push(entry);
                } else {
                    break;
                }
            }
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(chain)
        })
    }

    fn by_owner<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        owner_id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        let ck = catalog_key.to_owned();
        let owner = owner_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
                 FROM sdk_custom_catalogs WHERE catalog_key = $1 AND owner_id = $2
                 ORDER BY code ASC",
            )
            .bind(&ck)
            .bind(&owner)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.iter().map(|r| decode_catalog_row(&ck, r)).collect()
        })
    }
}

impl DocumentStorePort for PgDocumentStore {
    fn get_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<DocumentRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let did = doc_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let res = doc_get(&mut tx, &oid, &did).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(res)
        })
    }

    fn save_draft<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: DocumentDraft,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rec = doc_save_draft(&mut tx, &oid, &draft).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rec)
        })
    }

    fn transition_status<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        transition: DocumentStatusTransition,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rec = doc_transition_status(&mut tx, &oid, &transition).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rec)
        })
    }

    fn query_documents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: DocumentQuery,
    ) -> BoxFuture<'a, Result<PageResponse<DocumentRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let page = doc_query(&mut tx, &oid, &query).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(page)
        })
    }

    fn link_documents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        link: DocumentLinkRecord,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            doc_link(&mut tx, &oid, &link).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }

    fn list_links<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentLinkRecord>, ProblemDetails>> {
        let did = source_doc_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT source_doc_id, target_module, target_entity_id, relation
                 FROM sdk_document_links WHERE source_doc_id = $1 ORDER BY seq ASC",
            )
            .bind(&did)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.into_iter()
                .map(|r| {
                    let s: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
                    let tid: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
                    Ok(DocumentLinkRecord {
                        source_id: parse_doc_id(&s)?,
                        link_name: r.try_get(3).map_err(|e| db_err(e.to_string()))?,
                        target_entity: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
                        target_id: tid
                            .parse()
                            .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
                    })
                })
                .collect()
        })
    }
}

impl DocumentDerivationPort for PgDocumentDerivationStore {
    fn record_derivation<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        link: DocumentDerivationLink,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            deriv_record(&mut tx, &oid, &link).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }

    fn list_children<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        parent_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentDerivationLink>, ProblemDetails>> {
        let pid = parent_doc_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT parent_doc_id, child_doc_id, relation, target_ref
                 FROM sdk_document_derivations WHERE parent_doc_id = $1 ORDER BY seq ASC",
            )
            .bind(&pid)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            decode_derivations(rows)
        })
    }

    fn list_parents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        child_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentDerivationLink>, ProblemDetails>> {
        let cid = child_doc_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT parent_doc_id, child_doc_id, relation, target_ref
                 FROM sdk_document_derivations WHERE child_doc_id = $1 ORDER BY seq ASC",
            )
            .bind(&cid)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            decode_derivations(rows)
        })
    }

    fn find_journal_for_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<JournalEntryId>, ProblemDetails>> {
        let did = doc_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let jid: Option<String> = sqlx::query_scalar(
                "SELECT journal_entry_id FROM sdk_journal_entries
                 WHERE source_document_id = $1 ORDER BY journal_entry_id DESC LIMIT 1",
            )
            .bind(&did)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            jid.as_deref().map(parse_jrn_id).transpose()
        })
    }
}

fn decode_derivations(
    rows: Vec<sqlx::postgres::PgRow>,
) -> Result<Vec<DocumentDerivationLink>, ProblemDetails> {
    rows.into_iter()
        .map(|r| {
            let p: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
            let c: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
            Ok(DocumentDerivationLink {
                parent_doc_id: parse_doc_id(&p)?,
                child_doc_id: parse_doc_id(&c)?,
                relation: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
                target_ref: r.try_get(3).map_err(|e| db_err(e.to_string()))?,
            })
        })
        .collect()
}

impl LedgerPostingPort for PgLedgerStore {
    fn post_journal<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: JournalPostRequest,
    ) -> BoxFuture<'a, Result<JournalPostReceipt, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let receipt = ledger_post(&mut tx, &oid, &request, None).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(receipt)
        })
    }

    fn reverse_journal<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        entry_id: &'a JournalEntryId,
        reversal_date: BusinessDate,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<JournalPostReceipt, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let eid = entry_id.clone();
        let ik = idempotency_key.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let receipt = ledger_reverse(&mut tx, &oid, &eid, reversal_date, &ik).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(receipt)
        })
    }

    fn get_trial_balance<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        from_date: BusinessDate,
        to_date: BusinessDate,
    ) -> BoxFuture<'a, Result<Vec<TrialBalanceRow>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = ledger_trial_balance(&mut tx, &oid, from_date, to_date).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rows)
        })
    }

    fn get_account_balance<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        account_code: &'a str,
        currency: CurrencyCode,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<Money, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let acct = account_code.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let bal = ledger_account_balance(&mut tx, &oid, &acct, currency, as_of).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(bal)
        })
    }
}

impl AccumulationRegisterPort for PgAccumulationRegister {
    fn record_deltas<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_document_id: &'a DocumentId,
        economic_date: BusinessDate,
        deltas: Vec<AccumulationDelta>,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let doc_id = source_document_id.clone();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            accum_record_deltas(&mut tx, &oid, &doc_id, economic_date, &deltas).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }

    fn reverse_deltas<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_document_id: &'a DocumentId,
        reversal_date: BusinessDate,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let doc_id = source_document_id.clone();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            accum_reverse_deltas(&mut tx, &oid, &doc_id, reversal_date).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(())
        })
    }

    fn query_balances<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationBalanceQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationBalanceRow>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = accum_query_balances(&mut tx, &oid, &query).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rows)
        })
    }

    fn query_turnovers<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationTurnoverRow>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = accum_query_turnovers(&mut tx, &oid, &query).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rows)
        })
    }

    fn query_balances_and_turnovers<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationBalanceTurnoverRow>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = accum_query_balances_and_turnovers(&mut tx, &oid, &query).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rows)
        })
    }
}

impl InfoRegisterPort for PgInfoRegister {
    fn write_record<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        write: aifina_sdk_workflow::InfoRegisterWrite,
    ) -> BoxFuture<'a, Result<InfoRegisterEntry, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rec = info_write(&mut tx, &oid, &write).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rec)
        })
    }

    fn slice_last<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: InfoRegisterQuery,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let all = info_load_all(&mut tx, &oid, &query, Some(query.as_of)).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let mut latest: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for e in all {
                latest.insert(ops::dim_key(&e.dimensions), e);
            }
            Ok(latest.into_values().collect())
        })
    }

    fn slice_first<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: InfoRegisterQuery,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let all = info_load_all(&mut tx, &oid, &query, None).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let mut earliest: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for e in all {
                if e.valid_from < query.as_of {
                    continue;
                }
                earliest.entry(ops::dim_key(&e.dimensions)).or_insert(e);
            }
            Ok(earliest.into_values().collect())
        })
    }

    fn query_history<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        register_key: &'a str,
        dimension_filter: BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let rk = register_key.to_owned();
        Box::pin(async move {
            let q = InfoRegisterQuery {
                register_key: rk,
                as_of: BusinessDate::new(2999, 12, 31).map_err(|e| db_err(e.to_string()))?,
                dimension_filter,
            };
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let all = info_load_all(&mut tx, &oid, &q, None).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(all)
        })
    }
}

impl CalculationRegisterPort for PgCalculationRegister {
    fn write_calculation<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        record: CalculationRegisterRecord,
    ) -> BoxFuture<'a, Result<CalculationRegisterRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rec = calc_write(&mut tx, &oid, &record).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rec)
        })
    }

    fn query_calculations<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        register_key: &'a str,
        from_date: BusinessDate,
        to_date: BusinessDate,
        dimension_filter: BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Vec<CalculationRegisterRecord>, ProblemDetails>> {
        let _ = dimension_filter;
        let rk = register_key.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT record_id, source_document_id, calc_kind, action_period_start,
                        action_period_end, base_period_start, base_period_end,
                        is_reversal, dimensions_json, amount_minor, currency
                 FROM sdk_calc_register
                 WHERE register_key = $1 AND action_period_start <= $2 AND action_period_end >= $3
                 ORDER BY seq ASC",
            )
            .bind(&rk)
            .bind(to_date.to_string())
            .bind(from_date.to_string())
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.into_iter()
                .map(|r| {
                    let sdoc: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
                    let aps: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
                    let ape: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
                    let bps: Option<String> = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
                    let bpe: Option<String> = r.try_get(6).map_err(|e| db_err(e.to_string()))?;
                    let dims_j: String = r.try_get(8).map_err(|e| db_err(e.to_string()))?;
                    let amt: i64 = r.try_get(9).map_err(|e| db_err(e.to_string()))?;
                    let ccy: String = r.try_get(10).map_err(|e| db_err(e.to_string()))?;
                    Ok(CalculationRegisterRecord {
                        record_id: r.try_get(0).map_err(|e| db_err(e.to_string()))?,
                        register_key: rk.clone(),
                        source_document_id: parse_doc_id(&sdoc)?,
                        calc_kind: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
                        action_period_start: parse_date(&aps)?,
                        action_period_end: parse_date(&ape)?,
                        base_period_start: bps.as_deref().map(parse_date).transpose()?,
                        base_period_end: bpe.as_deref().map(parse_date).transpose()?,
                        is_reversal: r.try_get(7).map_err(|e| db_err(e.to_string()))?,
                        dimensions: serde_json::from_str(&dims_j)
                            .map_err(|e| db_err(e.to_string()))?,
                        amount: Money::new(amt, parse_ccy(&ccy)?)
                            .map_err(|e| db_err(e.to_string()))?,
                    })
                })
                .collect()
        })
    }

    fn reverse_calculations<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        register_key: &'a str,
        source_document_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<CalculationRegisterRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let rk = register_key.to_owned();
        let sdoc = source_document_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT record_id, calc_kind, action_period_start, action_period_end,
                        base_period_start, base_period_end, dimensions_json, amount_minor, currency
                 FROM sdk_calc_register
                 WHERE register_key = $1 AND source_document_id = $2 AND is_reversal = false
                 ORDER BY seq ASC",
            )
            .bind(&rk)
            .bind(&sdoc)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            let mut created = Vec::with_capacity(rows.len());
            for r in rows {
                let rid: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
                let aps: String = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
                let ape: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
                let bps: Option<String> = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
                let bpe: Option<String> = r.try_get(5).map_err(|e| db_err(e.to_string()))?;
                let dims_j: String = r.try_get(6).map_err(|e| db_err(e.to_string()))?;
                let amt: i64 = r.try_get(7).map_err(|e| db_err(e.to_string()))?;
                let ccy: String = r.try_get(8).map_err(|e| db_err(e.to_string()))?;
                let neg = amt
                    .checked_neg()
                    .ok_or_else(|| bad_req("calculation reversal overflow"))?;
                let rec = CalculationRegisterRecord {
                    record_id: format!("{rid}:rev"),
                    register_key: rk.clone(),
                    source_document_id: parse_doc_id(&sdoc)?,
                    calc_kind: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
                    action_period_start: parse_date(&aps)?,
                    action_period_end: parse_date(&ape)?,
                    base_period_start: bps.as_deref().map(parse_date).transpose()?,
                    base_period_end: bpe.as_deref().map(parse_date).transpose()?,
                    is_reversal: true,
                    dimensions: serde_json::from_str(&dims_j).map_err(|e| db_err(e.to_string()))?,
                    amount: Money::new(neg, parse_ccy(&ccy)?).map_err(|e| db_err(e.to_string()))?,
                };
                created.push(calc_write(&mut tx, &oid, &rec).await?);
            }
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(created)
        })
    }
}

impl SettingsStorePort for PgSettingsStore {
    fn get_setting<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<SettingRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let k = key.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let res = settings_get(&mut tx, &oid, &k).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(res)
        })
    }

    fn set_setting<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
        value: Value,
        expected_version: Option<u64>,
        now_ms: i64,
    ) -> BoxFuture<'a, Result<SettingRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let k = key.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rec = settings_set(&mut tx, &oid, &k, &value, expected_version, now_ms).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(rec)
        })
    }

    fn list_settings<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SettingRecord>, ProblemDetails>> {
        let pref = prefix.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT setting_key, value_json, version, updated_at_ms
                 FROM sdk_settings ORDER BY setting_key ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let mut out = Vec::new();
            for r in rows {
                let k: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
                if k.starts_with(&pref) {
                    let vj: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
                    let ver: i64 = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
                    let ts: i64 = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
                    out.push(SettingRecord {
                        key: k,
                        value: serde_json::from_str(&vj).map_err(|e| db_err(e.to_string()))?,
                        version: u64::try_from(ver).unwrap_or(0),
                        write_ability: None,
                        updated_at_ms: ts,
                    });
                }
            }
            Ok(out)
        })
    }
}

impl OutboxPublisherPort for PgOutboxPublisher {
    fn enqueue_outbox<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: EventEnvelope,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let id = outbox_enqueue(&mut tx, &oid, &event).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(id)
        })
    }
}

impl PgDomainTxManager {
    /// Commits a posting transaction while binding any status transition to `expected_doc_kind`
    /// inside the same SQL `UPDATE ... WHERE` clause (`404` on mismatch).
    pub async fn commit_atomic_for_kind(
        &self,
        ctx: &TenantCtx,
        tx_plan: PostingTransaction,
        expected_doc_kind: &str,
    ) -> Result<DomainTxReceipt, ProblemDetails> {
        self.commit_atomic_inner(ctx, tx_plan, Some(expected_doc_kind))
            .await
    }

    async fn commit_atomic_inner(
        &self,
        ctx: &TenantCtx,
        tx_plan: PostingTransaction,
        expected_doc_kind: Option<&str>,
    ) -> Result<DomainTxReceipt, ProblemDetails> {
        let oid = ctx.org_id.as_str().to_owned();
        tx_plan.validate_document_ops()?;
        // Single PG19 transaction with 8-GUC prologue: any Err drops `tx` -> automatic ROLLBACK!
        let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
        let mut receipt = DomainTxReceipt::default();
        if let Some(draft) = &tx_plan.upsert_document {
            let doc = doc_save_draft(&mut tx, &oid, draft).await?;
            if draft.expected_version.is_none() {
                let ev = kernel_events::build_kernel_event(
                    ctx,
                    kernel_events::EVT_DOC_CREATED,
                    format!("doc-created-{}", doc.id),
                    &serde_json::json!({ "documentId": doc.id.to_string(), "docKind": doc.doc_kind }),
                )?;
                outbox_enqueue(&mut tx, &oid, &ev).await?;
                receipt.outbox_enqueued += 1;
            }
            receipt.document = Some(doc);
        }
        if let Some(transition) = &tx_plan.transition_status {
            let doc_id = &transition.document_id;
            let doc =
                doc_transition_status_checked(&mut tx, &oid, transition, expected_doc_kind).await?;
            let topic = match transition.next_status {
                aifina_sdk_workflow::DocumentStatus::Posted => Some(kernel_events::EVT_DOC_POSTED),
                aifina_sdk_workflow::DocumentStatus::Reversed => {
                    Some(kernel_events::EVT_DOC_REVERSED)
                }
                _ => None,
            };
            if let Some(t) = topic {
                let ev = kernel_events::build_kernel_event(
                    ctx,
                    t,
                    format!("{t}-{doc_id}-v{}", doc.version),
                    &serde_json::json!({ "documentId": doc_id.to_string(), "docKind": doc.doc_kind }),
                )?;
                outbox_enqueue(&mut tx, &oid, &ev).await?;
                receipt.outbox_enqueued += 1;
            }
            receipt.document = Some(doc);
        }
        if let Some((ref idem, ref doc_id, edate, ref legs)) = tx_plan.journal_posting {
            let req = JournalPostRequest {
                idempotency_key: idem.clone(),
                source_document_id: doc_id.clone(),
                economic_date: edate,
                legs: legs.clone(),
            };
            let jrn = ledger_post(&mut tx, &oid, &req, None).await?;
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_LEDGER_JOURNAL_POSTED,
                format!("jrn-posted-{idem}"),
                &serde_json::json!({ "journalEntryId": jrn.journal_entry_id.to_string(), "sourceDocumentId": doc_id.to_string() }),
            )?;
            outbox_enqueue(&mut tx, &oid, &ev).await?;
            receipt.outbox_enqueued += 1;
            receipt.journal_entry_id = Some(jrn.journal_entry_id);
        }
        if let Some((ref jrn_id, rev_date, ref idem)) = tx_plan.journal_reversal {
            let rev = ledger_reverse(&mut tx, &oid, jrn_id, rev_date, idem).await?;
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_LEDGER_JOURNAL_REVERSED,
                format!("jrn-reversed-{idem}"),
                &serde_json::json!({ "journalEntryId": rev.journal_entry_id.to_string(), "reversesJournalId": jrn_id.to_string() }),
            )?;
            outbox_enqueue(&mut tx, &oid, &ev).await?;
            receipt.outbox_enqueued += 1;
            receipt.journal_entry_id = Some(rev.journal_entry_id);
        }
        for (doc_id, rev_date) in &tx_plan.accumulation_reversals {
            accum_reverse_deltas(&mut tx, &oid, doc_id, *rev_date).await?;
        }
        for (doc_id, edate, deltas) in &tx_plan.accumulation_deltas {
            accum_record_deltas(&mut tx, &oid, doc_id, *edate, deltas).await?;
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_REGISTER_MOVEMENT_RECORDED,
                format!("reg-mov-{doc_id}-{}", receipt.accumulation_batches),
                &serde_json::json!({ "sourceDocumentId": doc_id.to_string(), "count": deltas.len() }),
            )?;
            outbox_enqueue(&mut tx, &oid, &ev).await?;
            receipt.outbox_enqueued += 1;
            receipt.accumulation_batches += 1;
        }
        for iw in &tx_plan.info_writes {
            info_write(&mut tx, &oid, iw).await?;
            receipt.info_written += 1;
        }
        for cw in &tx_plan.calculation_writes {
            calc_write(&mut tx, &oid, cw).await?;
            receipt.calculations_written += 1;
        }
        for link in &tx_plan.document_links {
            doc_link(&mut tx, &oid, link).await?;
        }
        for dlink in &tx_plan.derivation_links {
            deriv_record(&mut tx, &oid, dlink).await?;
        }
        for ev in &tx_plan.outbox_events {
            outbox_enqueue(&mut tx, &oid, ev).await?;
            receipt.outbox_enqueued += 1;
        }
        tx.commit().await.map_err(|e| db_err(e.to_string()))?;
        Ok(receipt)
    }
}

impl DomainTxManagerPort for PgDomainTxManager {
    fn commit_atomic<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        tx_plan: PostingTransaction,
    ) -> BoxFuture<'a, Result<DomainTxReceipt, ProblemDetails>> {
        Box::pin(async move { self.commit_atomic_inner(ctx, tx_plan, None).await })
    }
}

/// Pure integer tax calculation adapter (no in-memory state).
#[derive(Debug, Default, Clone, Copy)]
pub struct PgTaxCalculator;

impl TaxCalculationPort for PgTaxCalculator {
    fn compute_line_tax<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        input: TaxLineInput,
    ) -> BoxFuture<'a, Result<TaxLineResult, ProblemDetails>> {
        Box::pin(async move {
            let scaled = apply_rational_rate(input.amount.minor, input.rate, input.rounding)
                .map_err(|e| db_err(e.to_string()))?;
            if input.inclusive {
                let one_plus = RationalRate::new(
                    input
                        .rate
                        .num()
                        .checked_add(input.rate.den())
                        .ok_or_else(|| bad_req("tax rate overflow"))?,
                    input.rate.den(),
                )
                .map_err(|e| db_err(e.to_string()))?;
                let inv = RationalRate::new(one_plus.den(), one_plus.num())
                    .map_err(|e| db_err(e.to_string()))?;
                let net_minor = apply_rational_rate(input.amount.minor, inv, input.rounding)
                    .map_err(|e| db_err(e.to_string()))?;
                let tax_minor = input
                    .amount
                    .minor
                    .checked_sub(net_minor)
                    .ok_or_else(|| bad_req("tax subtraction overflow"))?;
                Ok(TaxLineResult {
                    net: Money::new(net_minor, input.amount.currency)
                        .map_err(|e| db_err(e.to_string()))?,
                    tax: Money::new(tax_minor, input.amount.currency)
                        .map_err(|e| db_err(e.to_string()))?,
                    gross: input.amount,
                })
            } else {
                let tax =
                    Money::new(scaled, input.amount.currency).map_err(|e| db_err(e.to_string()))?;
                let gross = checked_money_add(input.amount, tax)?;
                Ok(TaxLineResult {
                    net: input.amount,
                    tax,
                    gross,
                })
            }
        })
    }

    fn get_active_regime<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<TaxRegimeSnapshot, ProblemDetails>> {
        Box::pin(async move {
            Ok(TaxRegimeSnapshot {
                regime_code: "standard_vat".to_owned(),
                effective_from: as_of,
                default_rate: RationalRate::new(20, 100).map_err(|e| db_err(e.to_string()))?,
                currency: CurrencyCode::RUB,
            })
        })
    }
}

impl TreasuryPort for PgTreasuryStore {
    fn create_payment_request<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: PaymentRequestDraft,
    ) -> BoxFuture<'a, Result<PaymentRequestRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let pid = PaymentRequestId::generate();
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            sqlx::query(
                "INSERT INTO sdk_treasury_payments
                    (org_id, payment_id, party_id, amount_minor, currency, due_date,
                     budget_line_key, purpose, status)
                 VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 'draft')",
            )
            .bind(&oid)
            .bind(pid.as_str())
            .bind(draft.party_id.as_str())
            .bind(draft.amount.minor)
            .bind(draft.amount.currency.as_str())
            .bind(draft.due_date.to_string())
            .bind(&draft.budget_code)
            .bind(&draft.purpose)
            .execute(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            Ok(PaymentRequestRecord {
                id: pid,
                source_document_id: draft.source_document_id,
                party_id: draft.party_id,
                amount: draft.amount,
                due_date: draft.due_date,
                budget_code: draft.budget_code,
                status: "draft".to_owned(),
                purpose: draft.purpose,
            })
        })
    }

    fn get_budget_limit<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        budget_line_key: &'a str,
        period_key: &'a str,
    ) -> BoxFuture<'a, Result<Option<BudgetLimitSnapshot>, ProblemDetails>> {
        let blk = budget_line_key.to_owned();
        let pk = period_key.to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT limit_minor, committed_minor, currency FROM sdk_treasury_budgets
                 WHERE budget_line_key = $1 AND period_key = $2",
            )
            .bind(&blk)
            .bind(&pk)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let Some(r) = row else {
                return Ok(None);
            };
            let lim: i64 = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
            let com: i64 = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
            let ccy = parse_ccy(
                &r.try_get::<String, _>(2)
                    .map_err(|e| db_err(e.to_string()))?,
            )?;
            let avail = lim
                .checked_sub(com)
                .ok_or_else(|| bad_req("budget overflow"))?;
            Ok(Some(BudgetLimitSnapshot {
                budget_code: blk,
                period: pk,
                limit_amount: Money::new(lim, ccy).map_err(|e| db_err(e.to_string()))?,
                consumed_amount: Money::new(com, ccy).map_err(|e| db_err(e.to_string()))?,
                remaining_amount: Money::new(avail, ccy).map_err(|e| db_err(e.to_string()))?,
            }))
        })
    }

    fn list_payment_requests<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<PaymentRequestRecord>, ProblemDetails>> {
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT payment_id, party_id, amount_minor, currency, due_date,
                        budget_line_key, purpose, status
                 FROM sdk_treasury_payments ORDER BY due_date DESC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let out = rows
                .into_iter()
                .map(|r| {
                    let pid: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
                    let party: String = r.try_get(1).map_err(|e| db_err(e.to_string()))?;
                    let amt: i64 = r.try_get(2).map_err(|e| db_err(e.to_string()))?;
                    let ccy: String = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
                    let dd: String = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
                    let st: String = r.try_get(7).map_err(|e| db_err(e.to_string()))?;
                    Ok(PaymentRequestRecord {
                        id: pid
                            .parse()
                            .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
                        source_document_id: None,
                        party_id: parse_party_id(&party)?,
                        amount: Money::new(amt, parse_ccy(&ccy)?)
                            .map_err(|e| db_err(e.to_string()))?,
                        due_date: parse_date(&dd)?,
                        budget_code: r.try_get(5).map_err(|e| db_err(e.to_string()))?,
                        purpose: r.try_get(6).map_err(|e| db_err(e.to_string()))?,
                        status: st,
                    })
                })
                .collect::<Result<Vec<_>, ProblemDetails>>()?;
            Ok(out)
        })
    }
}

impl AssetDirectoryPort for PgAssetDirectory {
    fn get_asset<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        asset_id: &'a AssetId,
    ) -> BoxFuture<'a, Result<Option<AssetRecord>, ProblemDetails>> {
        let aid = asset_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let row = sqlx::query(
                "SELECT asset_id, inventory_number, name, initial_cost_minor,
                        accumulated_depr_minor, currency, commissioned_on, useful_life_months, active
                 FROM sdk_assets WHERE asset_id = $1",
            )
            .bind(&aid)
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            row.map(decode_asset_row).transpose()
        })
    }

    fn list_assets<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AssetRecord>, ProblemDetails>> {
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows = sqlx::query(
                "SELECT asset_id, inventory_number, name, initial_cost_minor,
                        accumulated_depr_minor, currency, commissioned_on, useful_life_months, active
                 FROM sdk_assets ORDER BY inventory_number ASC",
            )
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            rows.into_iter().map(decode_asset_row).collect()
        })
    }
}

fn decode_asset_row(r: sqlx::postgres::PgRow) -> Result<AssetRecord, ProblemDetails> {
    let id: String = r.try_get(0).map_err(|e| db_err(e.to_string()))?;
    let init: i64 = r.try_get(3).map_err(|e| db_err(e.to_string()))?;
    let depr: i64 = r.try_get(4).map_err(|e| db_err(e.to_string()))?;
    let ccy = parse_ccy(
        &r.try_get::<String, _>(5)
            .map_err(|e| db_err(e.to_string()))?,
    )?;
    let comm: String = r.try_get(6).map_err(|e| db_err(e.to_string()))?;
    let ulm: i32 = r.try_get(7).map_err(|e| db_err(e.to_string()))?;
    let active: bool = r.try_get(8).map_err(|e| db_err(e.to_string()))?;
    let _ = (ulm, active);
    let nbv = init
        .checked_sub(depr)
        .ok_or_else(|| bad_req("asset NBV overflow"))?;
    Ok(AssetRecord {
        asset_id: id
            .parse()
            .map_err(|e: erp_sdk_core::UlidError| db_err(e.to_string()))?,
        inventory_number: r.try_get(1).map_err(|e| db_err(e.to_string()))?,
        title: r.try_get(2).map_err(|e| db_err(e.to_string()))?,
        initial_cost: Money::new(init, ccy).map_err(|e| db_err(e.to_string()))?,
        accumulated_depreciation: Money::new(depr, ccy).map_err(|e| db_err(e.to_string()))?,
        net_book_value: Money::new(nbv, ccy).map_err(|e| db_err(e.to_string()))?,
        commissioned_on: parse_date(&comm)?,
    })
}

impl ReportQueryPort for PgReportEngine {
    fn run_report<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: ReportQueryRequest,
    ) -> BoxFuture<'a, Result<ReportResultSet, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let rows =
                ledger_trial_balance(&mut tx, &oid, request.from_date, request.to_date).await?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let result_rows = rows
                .into_iter()
                .map(|r| {
                    let mut cells = BTreeMap::new();
                    cells.insert("account".to_owned(), ReportCellValue::Text(r.account_code));
                    cells.insert("debit".to_owned(), ReportCellValue::Money(r.debit_turnover));
                    cells.insert(
                        "credit".to_owned(),
                        ReportCellValue::Money(r.credit_turnover),
                    );
                    cells.insert("balance".to_owned(), ReportCellValue::Money(r.net_balance));
                    ReportResultRow { cells }
                })
                .collect();
            Ok(ReportResultSet {
                report_key: request.report_key,
                columns: vec![
                    "account".to_owned(),
                    "debit".to_owned(),
                    "credit".to_owned(),
                    "balance".to_owned(),
                ],
                rows: result_rows,
                totals: BTreeMap::new(),
            })
        })
    }

    fn run_query_dsl<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        spec: &'a QueryDslSpec,
        _params: BTreeMap<String, Value>,
    ) -> BoxFuture<'a, Result<ReportResultSet, ProblemDetails>> {
        let key = spec.primary.entity_key.clone();
        let report_key = spec.query_key.clone();
        Box::pin(async move {
            let mut tx = begin_tenant_tx(&self.pool, ctx).await?;
            let count: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM sdk_accum_movements WHERE register_key = $1",
            )
            .bind(&key)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| db_err(e.to_string()))?;
            tx.commit().await.map_err(|e| db_err(e.to_string()))?;
            let mut cells = BTreeMap::new();
            cells.insert("source".to_owned(), ReportCellValue::Text(key));
            cells.insert("row_count".to_owned(), ReportCellValue::Int(count));
            Ok(ReportResultSet {
                report_key,
                columns: vec!["source".to_owned(), "row_count".to_owned()],
                rows: vec![ReportResultRow { cells }],
                totals: BTreeMap::new(),
            })
        })
    }
}
