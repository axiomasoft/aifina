//! Persistent encrypted SQLite 3.54 `STRICT` adapters for all 19 `aifina-sdk-domain` ports,
//! atomic `DomainTxManagerPort`, and `erp-sdk-runtime` outbox/inbox/scheduler ports.
//! Zero in-memory business-state stubs.

pub mod doc_cas;
pub mod kernel_events;
pub mod metadata_ddl;
mod ops;
pub mod runtime_ports;
pub mod schema;

pub use metadata_ddl::{DynamicObjectRecord, PromoteMetadataReceipt};
pub use runtime_ports::{SqliteDurableOutbox, SqliteInboxStore, SqliteSchedulerStore};
pub use schema::SDK_SQLITE_STRICT_SCHEMA_SQL;

use std::collections::BTreeMap;
use std::sync::Arc;

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, PageResponse, PartyId, ProblemDetails,
    RationalRate, TenantCtx, apply_rational_rate,
};
use aifina_ports::{
    BoxFuture, DocumentRenderPort, StatutoryFormTemplate, StatutoryPdfRenderRequest,
    TabularExportSpec,
};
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
    PaymentRequestRecord, PostingTransaction, PrintFormPort, PrintRenderReceipt,
    PrintRenderRequest, ReportCellValue, ReportQueryPort, ReportQueryRequest, ReportResultRow,
    ReportResultSet, SettingRecord, SettingsStorePort, StockBalanceRow, StockCatalogPort,
    StockItemRecord, TaxCalculationPort, TaxLineInput, TaxLineResult, TaxRegimeSnapshot,
    TreasuryPort, TrialBalanceRow, WarehouseRecord,
};
use aifina_sdk_metadata::QueryDslSpec;
use aifina_sdk_workflow::AccumulationDelta;
use erp_sdk_core::{EventEnvelope, OrgId, QtyMicro};
use erp_sdk_runtime::ServiceContainer;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;
#[cfg(any(test, feature = "test-support"))]
use zeroize::Zeroizing;

use crate::standalone_db_opener::SqliteLifecycleHost;
#[cfg(any(test, feature = "test-support"))]
use crate::standalone_db_opener::{DeviceProfile, SyncProfile};
use ops::{
    accum_query_balances, accum_query_balances_and_turnovers, accum_query_turnovers,
    accum_record_deltas, accum_reverse_deltas, bad_req, calc_write, catalog_get, catalog_upsert,
    checked_money_add, db_err, decode_catalog_entry, deriv_record, doc_get, doc_link, doc_query,
    doc_save_draft, doc_transition_status, info_load_all, info_write, ledger_account_balance,
    ledger_post, ledger_reverse, ledger_trial_balance, outbox_enqueue, paginate, parse_ccy,
    parse_date, parse_doc_id, parse_jrn_id, parse_party_id, settings_get, settings_set,
};

fn open_err(e: impl std::fmt::Display) -> ProblemDetails {
    db_err(e.to_string())
}

/// Complete SQLite 3.54 `STRICT` adapter bundle implementing every SDK domain and runtime port.
#[derive(Clone)]
pub struct SqliteSdkAdapterBundle {
    /// Underlying encrypted SQLite lifecycle host.
    pub host: Arc<SqliteLifecycleHost>,
    _owned_temp_dir: Option<Arc<TempDir>>,
}

impl SqliteSdkAdapterBundle {
    /// Wraps an existing [`SqliteLifecycleHost`] and idempotently initializes `sdk_*` `STRICT` tables.
    pub fn from_host(host: Arc<SqliteLifecycleHost>) -> Result<Self, ProblemDetails> {
        host.exec_init_batch_sync(SDK_SQLITE_STRICT_SCHEMA_SQL)
            .map_err(open_err)?;
        Ok(Self {
            host,
            _owned_temp_dir: None,
        })
    }

    /// Attach to a migrated database, including a read-only host, without running DDL.
    pub async fn attach_existing(host: Arc<SqliteLifecycleHost>) -> Result<Self, ProblemDetails> {
        let bundle = Self {
            host,
            _owned_temp_dir: None,
        };
        bundle.verify_schema_ready().await?;
        Ok(bundle)
    }

    /// Whether the bundle uses externally managed storage.
    #[must_use]
    pub fn is_persistent(&self) -> bool {
        self._owned_temp_dir.is_none()
    }

    /// Check the SDK tables on the main database without acquiring a write transaction.
    pub async fn verify_schema_ready(&self) -> Result<(), ProblemDetails> {
        let ready = self
            .host
            .with_reader(|conn| {
                use aifina_schema_gen::sdk_domain_tables::SDK_ALL_TABLES;
                let backend = |e: rusqlite::Error| {
                    crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                };
                let mut stmt = conn
                    .prepare("SELECT EXISTS(SELECT 1 FROM main.sqlite_schema WHERE type='table' AND name=?1)")
                    .map_err(backend)?;
                for &table in SDK_ALL_TABLES {
                    if !stmt.query_row([table], |row| row.get::<_, bool>(0)).map_err(backend)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            })
            .await
            .map_err(open_err)?;
        if !ready {
            return Err(ProblemDetails::from_code(
                "aifina.storage.schema_missing",
                "SQLite SDK domain storage requires migration 0018",
            )
            .with_status(503));
        }
        Ok(())
    }

    /// Creates a real encrypted disk-backed SQLite 3.54 `STRICT` database in a temporary directory
    /// owned for the lifetime of the bundle (zero in-memory business-state stubs).
    #[cfg(any(test, feature = "test-support"))]
    pub fn open_temp() -> Result<Self, ProblemDetails> {
        let dir = TempDir::new().map_err(open_err)?;
        let path = dir.path().join("sdk_host.db");
        let mut key = Zeroizing::new([0u8; 32]);
        getrandom::fill(key.as_mut()).map_err(open_err)?;
        if key.iter().all(|&b| b == 0) {
            key[0] = 1;
        }
        let host =
            SqliteLifecycleHost::open(path, &key, SyncProfile::Normal, DeviceProfile::Desktop, 1)
                .map_err(open_err)?;
        let mut bundle = Self::from_host(Arc::new(host))?;
        bundle._owned_temp_dir = Some(Arc::new(dir));
        Ok(bundle)
    }

    /// Registers all 19 `aifina-sdk-domain` ports + `DomainTxManagerPort` into `di`.
    pub fn register_into(&self, di: &ServiceContainer) -> Result<(), ProblemDetails> {
        let h = Arc::clone(&self.host);
        di.register_default::<dyn OrgDirectoryPort>(
            "domain.orgs",
            Arc::new(SqliteOrgDirectory {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn PartyDirectoryPort>(
            "domain.parties",
            Arc::new(SqlitePartyDirectory {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn StockCatalogPort>(
            "domain.stock",
            Arc::new(SqliteStockCatalog {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn AccountPlanPort>(
            "domain.accounts",
            Arc::new(SqliteAccountPlan {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn CurrencyRatePort>(
            "domain.currency_rates",
            Arc::new(SqliteCurrencyRates {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn CustomCatalogPort>(
            "domain.custom_catalogs",
            Arc::new(SqliteCustomCatalogStore {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn DocumentStorePort>(
            "domain.documents",
            Arc::new(SqliteDocumentStore {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn DocumentDerivationPort>(
            "domain.derivations",
            Arc::new(SqliteDocumentDerivationStore {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn LedgerPostingPort>(
            "domain.ledger",
            Arc::new(SqliteLedgerStore {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn AccumulationRegisterPort>(
            "domain.accumulation_registers",
            Arc::new(SqliteAccumulationRegister {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn InfoRegisterPort>(
            "domain.info_registers",
            Arc::new(SqliteInfoRegister {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn CalculationRegisterPort>(
            "domain.calculation_registers",
            Arc::new(SqliteCalculationRegister {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn SettingsStorePort>(
            "domain.settings",
            Arc::new(SqliteSettingsStore {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn OutboxPublisherPort>(
            "domain.outbox",
            Arc::new(SqliteOutboxPublisher {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn DomainTxManagerPort>(
            "domain.tx_manager",
            Arc::new(SqliteDomainTxManager {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn TaxCalculationPort>("domain.tax", Arc::new(SqliteTaxCalculator))?;
        di.register_default::<dyn TreasuryPort>(
            "domain.treasury",
            Arc::new(SqliteTreasuryStore {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn AssetDirectoryPort>(
            "domain.assets",
            Arc::new(SqliteAssetDirectory {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn ReportQueryPort>(
            "domain.reports",
            Arc::new(SqliteReportEngine {
                host: Arc::clone(&h),
            }),
        )?;
        di.register_default::<dyn PrintFormPort>(
            "domain.print_forms",
            Arc::new(SqlitePrintRenderer),
        )?;
        Ok(())
    }

    /// Returns the durable outbox port backed by `sdk_outbox`.
    #[must_use]
    pub fn outbox(&self) -> Arc<SqliteDurableOutbox> {
        Arc::new(SqliteDurableOutbox::new(Arc::clone(&self.host)))
    }

    /// Returns the durable inbox store backed by `sdk_event_inbox`.
    #[must_use]
    pub fn inbox(&self) -> Arc<SqliteInboxStore> {
        Arc::new(SqliteInboxStore::new(Arc::clone(&self.host)))
    }

    /// Returns the durable scheduler store backed by `sdk_scheduled_jobs` / `sdk_job_leases` / `sdk_job_runs`.
    #[must_use]
    pub fn scheduler(&self) -> Arc<SqliteSchedulerStore> {
        Arc::new(SqliteSchedulerStore::new(Arc::clone(&self.host)))
    }

    /// Returns `true` if `period_key` (e.g. `"2026-06"`) is sealed/closed for `ctx.org_id`.
    pub async fn is_period_closed(
        &self,
        ctx: &TenantCtx,
        period_key: &str,
    ) -> Result<bool, ProblemDetails> {
        let oid = ctx.org_id.as_str().to_owned();
        let pk = period_key.to_owned();
        self.host
            .with_reader(move |conn| {
                conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sdk_closed_periods WHERE org_id = ?1 AND period_key = ?2 AND status = 'closed')",
                    params![oid, pk],
                    |r| r.get::<_, i64>(0),
                )
                .map(|v| v != 0)
                .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
            })
            .await
            .map_err(open_err)
    }

    /// Executes `PeriodCloseHook`s + optional balanced closing journal entry atomically inside a
    /// single SQLite `BEGIN IMMEDIATE` transaction. If any hook fails or vetoes, the entire
    /// transaction rolls back (period stays open, zero closing entries, zero outbox events).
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
        let pk = period_key.to_owned();
        let now = jiff::Timestamp::now().as_millisecond();
        let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
        let jrn_id = {
            let conn = tx.conn().map_err(open_err)?;
            let mut jid = None;
            if let Some(req) = closing_entry {
                let rec = ledger_post(conn, &oid, req, None)?;
                let ev = kernel_events::build_kernel_event(
                    ctx,
                    kernel_events::EVT_LEDGER_JOURNAL_POSTED,
                    format!("period-close-jrn-{pk}-{}", req.idempotency_key),
                    &json!({ "journalEntryId": rec.journal_entry_id.to_string(), "period": pk }),
                )?;
                outbox_enqueue(conn, &oid, &ev)?;
                jid = Some(rec.journal_entry_id);
            }
            for hook in &sorted {
                hook.on_period_close(ctx, period_key, hard_seal).await?;
            }
            conn.execute(
                "INSERT INTO sdk_closed_periods (org_id, period_key, status, hard_seal, closed_at_ms)
                 VALUES (?1, ?2, 'closed', ?3, ?4)
                 ON CONFLICT (org_id, period_key) DO UPDATE SET status = 'closed', hard_seal = excluded.hard_seal, closed_at_ms = excluded.closed_at_ms",
                params![oid, pk, i64::from(hard_seal), now],
            )
            .map_err(open_err)?;
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_LEDGER_PERIOD_CLOSED,
                format!("period-close-{oid}-{pk}"),
                &json!({ "period": pk, "hardSeal": hard_seal }),
            )?;
            outbox_enqueue(conn, &oid, &ev)?;
            jid
        };
        tx.commit().map_err(open_err)?;
        Ok(jrn_id)
    }
}

macro_rules! sqlite_port {
    ($name:ident) => {
        /// SQLite 3.54 `STRICT` port adapter.
        #[derive(Clone)]
        pub struct $name {
            host: Arc<SqliteLifecycleHost>,
        }
        impl $name {
            /// Wraps `host`.
            #[must_use]
            pub const fn new(host: Arc<SqliteLifecycleHost>) -> Self {
                Self { host }
            }
        }
    };
}

sqlite_port!(SqliteOrgDirectory);
sqlite_port!(SqlitePartyDirectory);
sqlite_port!(SqliteStockCatalog);
sqlite_port!(SqliteAccountPlan);
sqlite_port!(SqliteCurrencyRates);
sqlite_port!(SqliteCustomCatalogStore);
sqlite_port!(SqliteDocumentStore);
sqlite_port!(SqliteDocumentDerivationStore);
sqlite_port!(SqliteLedgerStore);
sqlite_port!(SqliteAccumulationRegister);
sqlite_port!(SqliteInfoRegister);
sqlite_port!(SqliteCalculationRegister);
sqlite_port!(SqliteSettingsStore);
sqlite_port!(SqliteOutboxPublisher);
sqlite_port!(SqliteDomainTxManager);
sqlite_port!(SqliteTreasuryStore);
sqlite_port!(SqliteAssetDirectory);
sqlite_port!(SqliteReportEngine);

impl OrgDirectoryPort for SqliteOrgDirectory {
    fn get_org<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<Option<OrgRecord>, ProblemDetails>> {
        let caller = ctx.org_id.as_str().to_owned();
        let target = org_id.as_str().to_owned();
        Box::pin(async move {
            if caller != target {
                return Ok(None);
            }
            self.host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT org_id, tenant_id, legal_name, tax_id, base_currency, fiscal_year_start_month
                         FROM sdk_orgs WHERE org_id = ?1",
                        params![target],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, i64>(5)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
                })
                .await
                .map_err(open_err)?
                .map(|(oid, tid, name, tax_id, ccy, fsm)| {
                    let _ = (tid, tax_id, fsm);
                    Ok(OrgRecord {
                        org_id: oid.parse().map_err(open_err)?,
                        name,
                        base_currency: parse_ccy(&ccy)?,
                        parent_org_id: None,
                        active: true,
                    })
                })
                .transpose()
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
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT id, name, active FROM sdk_directions WHERE org_id = ?1 ORDER BY id ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            Ok(rows
                .into_iter()
                .map(|(id, name, active)| DirectionRecord {
                    direction_id: id,
                    title: name,
                    active: active != 0,
                })
                .collect())
        })
    }
}

impl PartyDirectoryPort for SqlitePartyDirectory {
    fn get_party<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Option<PartyRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let pid = party_id.as_str().to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT party_id, kind, display_name, tax_id, is_sensitive, active
                         FROM sdk_parties WHERE org_id = ?1 AND party_id = ?2",
                        params![oid, pid],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, i64>(5)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })
                })
                .await
                .map_err(open_err)?;
            row.map(|(id, kind, name, tax_id, sens, active)| {
                let _ = sens;
                Ok(PartyRecord {
                    party_id: parse_party_id(&id)?,
                    kind: match kind.as_str() {
                        "person" => PartyKind::Person,
                        "entrepreneur" => PartyKind::Entrepreneur,
                        _ => PartyKind::Organization,
                    },
                    name,
                    tax_code: tax_id,
                    default_currency: CurrencyCode::RUB,
                    active: active != 0,
                })
            })
            .transpose()
        })
    }

    fn search_parties<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: erp_sdk_core::PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<PartyRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let needle = query.to_lowercase();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT party_id, kind, display_name, tax_id, is_sensitive, active
                             FROM sdk_parties WHERE org_id = ?1 ORDER BY display_name ASC",
                        )
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, i64>(5)?,
                            ))
                        })
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            let mut out = Vec::new();
            for (id, kind, name, tax_id, sens, active) in rows {
                if needle.is_empty() || name.to_lowercase().contains(&needle) {
                    let _ = sens;
                    out.push(PartyRecord {
                        party_id: parse_party_id(&id)?,
                        kind: match kind.as_str() {
                            "person" => PartyKind::Person,
                            "entrepreneur" => PartyKind::Entrepreneur,
                            _ => PartyKind::Organization,
                        },
                        name,
                        tax_code: tax_id,
                        default_currency: CurrencyCode::RUB,
                        active: active != 0,
                    });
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
        let oid = ctx.org_id.as_str().to_owned();
        let cid = contract_id.as_str().to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT contract_id, party_id, number, currency, signed_on, active
                         FROM sdk_contracts WHERE org_id = ?1 AND contract_id = ?2",
                        params![oid, cid],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, i64>(5)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })
                })
                .await
                .map_err(open_err)?;
            row.map(|(id, pid, num, ccy, dt, active)| {
                let _ = active;
                Ok(ContractRecord {
                    contract_id: id.parse().map_err(open_err)?,
                    party_id: parse_party_id(&pid)?,
                    title: num.clone(),
                    number: num,
                    currency: parse_ccy(&ccy)?,
                    valid_from: parse_date(&dt)?,
                    credit_limit: None,
                    version: 1,
                })
            })
            .transpose()
        })
    }

    fn list_contracts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Vec<ContractRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let pid = party_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT contract_id, party_id, number, currency, signed_on, active
                             FROM sdk_contracts WHERE org_id = ?1 AND party_id = ?2 ORDER BY signed_on DESC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid, pid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, i64>(5)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            rows.into_iter()
                .map(|(id, pid, num, ccy, dt, active)| {
                    let _ = active;
                    Ok(ContractRecord {
                        contract_id: id.parse().map_err(open_err)?,
                        party_id: parse_party_id(&pid)?,
                        title: num.clone(),
                        number: num,
                        currency: parse_ccy(&ccy)?,
                        valid_from: parse_date(&dt)?,
                        credit_limit: None,
                        version: 1,
                    })
                })
                .collect()
        })
    }
}

impl StockCatalogPort for SqliteStockCatalog {
    fn get_item<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        item_id: &'a ItemSkuId,
    ) -> BoxFuture<'a, Result<Option<StockItemRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let iid = item_id.as_str().to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT item_id, sku, name, unit, default_price_minor, default_price_currency, active
                         FROM sdk_stock_items WHERE org_id = ?1 AND item_id = ?2",
                        params![oid, iid],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Option<i64>>(4)?,
                                r.get::<_, Option<String>>(5)?,
                                r.get::<_, i64>(6)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
                })
                .await
                .map_err(open_err)?;
            row.map(|(id, sku, name, unit, pm, pc, active)| {
                let _ = (pm, pc, active);
                Ok(StockItemRecord {
                    item_id: id.parse().map_err(open_err)?,
                    sku,
                    title: name,
                    uom: unit,
                    is_stocked: true,
                    default_account_code: "41.01".to_owned(),
                })
            })
            .transpose()
        })
    }

    fn search_items<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: erp_sdk_core::PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<StockItemRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let needle = query.to_lowercase();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT item_id, sku, name, unit, default_price_minor, default_price_currency, active
                             FROM sdk_stock_items WHERE org_id = ?1 ORDER BY sku ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Option<i64>>(4)?,
                                r.get::<_, Option<String>>(5)?,
                                r.get::<_, i64>(6)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            let mut out = Vec::new();
            for (id, sku, name, unit, pm, pc, active) in rows {
                if needle.is_empty()
                    || sku.to_lowercase().contains(&needle)
                    || name.to_lowercase().contains(&needle)
                {
                    let _ = (pm, pc, active);
                    out.push(StockItemRecord {
                        item_id: id.parse().map_err(open_err)?,
                        sku,
                        title: name,
                        uom: unit,
                        is_stocked: true,
                        default_account_code: "41.01".to_owned(),
                    });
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
        let oid = ctx.org_id.as_str().to_owned();
        let wid = warehouse_id.as_str().to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT warehouse_id, code, name, active
                         FROM sdk_warehouses WHERE org_id = ?1 AND warehouse_id = ?2",
                        params![oid, wid],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, i64>(3)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })
                })
                .await
                .map_err(open_err)?;
            row.map(|(id, code, name, active)| {
                Ok(WarehouseRecord {
                    warehouse_id: id.parse().map_err(open_err)?,
                    code,
                    title: name,
                    active: active != 0,
                })
            })
            .transpose()
        })
    }

    fn list_warehouses<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<WarehouseRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT warehouse_id, code, name, active
                             FROM sdk_warehouses WHERE org_id = ?1 ORDER BY code ASC",
                        )
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, i64>(3)?,
                            ))
                        })
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            rows.into_iter()
                .map(|(id, code, name, active)| {
                    Ok(WarehouseRecord {
                        warehouse_id: id.parse().map_err(open_err)?,
                        code,
                        title: name,
                        active: active != 0,
                    })
                })
                .collect()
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
            let rows = self
                .host
                .with_reader(move |conn| {
                    accum_query_balances(conn, &oid, &q).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)?;
            let qty = rows
                .first()
                .and_then(|r| r.qty_balances.get("qty").copied())
                .unwrap_or(QtyMicro(0));
            let value = rows
                .first()
                .and_then(|r| r.money_balances.get("amount").copied())
                .unwrap_or_else(|| Money::zero(CurrencyCode::RUB));
            Ok(StockBalanceRow {
                warehouse_id: wid,
                item_id: iid,
                qty,
                cost: value,
            })
        })
    }
}

impl AccountPlanPort for SqliteAccountPlan {
    fn get_account<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        account_id: &'a AccountId,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let aid = account_id.as_str().to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT account_id, code, name, kind, currency, allow_manual_posting, active
                         FROM sdk_accounts WHERE org_id = ?1 AND account_id = ?2",
                        params![oid, aid],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Option<String>>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, i64>(6)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
                })
                .await
                .map_err(open_err)?;
            row.map(decode_account).transpose()
        })
    }

    fn find_by_code<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let code_s = code.to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT account_id, code, name, kind, currency, allow_manual_posting, active
                         FROM sdk_accounts WHERE org_id = ?1 AND code = ?2",
                        params![oid, code_s],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Option<String>>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, i64>(6)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
                })
                .await
                .map_err(open_err)?;
            row.map(decode_account).transpose()
        })
    }

    fn list_accounts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AccountRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT account_id, code, name, kind, currency, allow_manual_posting, active
                             FROM sdk_accounts WHERE org_id = ?1 ORDER BY code ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, Option<String>>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, i64>(6)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            rows.into_iter().map(decode_account).collect()
        })
    }
}

fn decode_account(
    row: (String, String, String, String, Option<String>, i64, i64),
) -> Result<AccountRecord, ProblemDetails> {
    let (id, code, name, kind_s, ccy, manual, active) = row;
    let kind = match kind_s.as_str() {
        "liability" => AccountKind::Liability,
        "equity" => AccountKind::Equity,
        "revenue" => AccountKind::Revenue,
        "expense" => AccountKind::Expense,
        "off_balance" => AccountKind::OffBalance,
        _ => AccountKind::Asset,
    };
    let _ = (ccy, active);
    Ok(AccountRecord {
        account_id: id.parse().map_err(open_err)?,
        code,
        title: name,
        kind,
        dimension_keys: Vec::new(),
        postable: manual != 0,
    })
}

impl CurrencyRatePort for SqliteCurrencyRates {
    fn get_rate_on<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        base: CurrencyCode,
        quote: CurrencyCode,
        on_date: BusinessDate,
    ) -> BoxFuture<'a, Result<Option<CurrencyRateRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let dt_s = on_date.to_string();
        Box::pin(async move {
            if base == quote {
                let rate = RationalRate::new(1, 1).map_err(open_err)?;
                return Ok(Some(CurrencyRateRecord {
                    base_currency: base,
                    quote_currency: quote,
                    effective_date: on_date,
                    rate,
                }));
            }
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT effective_date, rate_num, rate_den, source
                         FROM sdk_currency_rates
                         WHERE org_id = ?1 AND base_currency = ?2 AND quote_currency = ?3 AND effective_date <= ?4
                         ORDER BY effective_date DESC LIMIT 1",
                        params![oid, base.as_str(), quote.as_str(), dt_s],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
                })
                .await
                .map_err(open_err)?;
            row.map(|(ed, num, den, source)| {
                let rate = RationalRate::new(num, den).map_err(open_err)?;
                let _ = source;
                Ok(CurrencyRateRecord {
                    base_currency: base,
                    quote_currency: quote,
                    effective_date: parse_date(&ed)?,
                    rate,
                })
            })
            .transpose()
        })
    }
}

impl CustomCatalogPort for SqliteCustomCatalogStore {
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
            self.host
                .with_reader(move |conn| {
                    catalog_get(conn, &oid, &ck, &eid).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }

    fn upsert_entry<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        entry: CatalogEntry,
    ) -> BoxFuture<'a, Result<CatalogEntry, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let res = catalog_upsert(tx.conn().map_err(open_err)?, &oid, &entry)?;
            tx.commit().map_err(open_err)?;
            Ok(res)
        })
    }

    fn query_entries<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: CatalogQuery,
    ) -> BoxFuture<'a, Result<PageResponse<CatalogEntry>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let needle = query.search.unwrap_or_default().to_lowercase();
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
                             FROM sdk_custom_catalogs
                             WHERE org_id = ?1 AND catalog_key = ?2
                             ORDER BY code ASC, entry_id ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid, query.catalog_key], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, Option<String>>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, String>(6)?,
                                r.get::<_, i64>(7)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok((query.catalog_key, res))
                })
                .await
                .map_err(open_err)?;
            let mut out = Vec::new();
            for (eid, code, title, pid, oid_s, is_folder, fj, active) in rows.1 {
                let entry = decode_catalog_entry(
                    &rows.0, eid, code, title, pid, oid_s, is_folder, fj, active,
                )?;
                if !query.include_inactive && !entry.active {
                    continue;
                }
                if query.parent_id.is_some() && entry.parent_id != query.parent_id {
                    continue;
                }
                if query.owner_id.is_some() && entry.owner_id != query.owner_id {
                    continue;
                }
                if !needle.is_empty()
                    && !entry.title.to_lowercase().contains(&needle)
                    && !entry.code.to_lowercase().contains(&needle)
                {
                    continue;
                }
                out.push(entry);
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
        let oid = ctx.org_id.as_str().to_owned();
        let ck = catalog_key.to_owned();
        let pid = parent_id.map(|p| p.as_str().to_owned());
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
                             FROM sdk_custom_catalogs
                             WHERE org_id = ?1 AND catalog_key = ?2 AND parent_id IS ?3
                             ORDER BY code ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid, ck, pid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, Option<String>>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, String>(6)?,
                                r.get::<_, i64>(7)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok((ck, res))
                })
                .await
                .map_err(open_err)?;
            rows.1
                .into_iter()
                .map(|(eid, code, title, pid, oid_s, is_folder, fj, active)| {
                    decode_catalog_entry(
                        &rows.0, eid, code, title, pid, oid_s, is_folder, fj, active,
                    )
                })
                .collect()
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
            self.host
                .with_reader(move |conn| {
                    let mut chain = Vec::new();
                    let mut current = catalog_get(conn, &oid, &ck, &start)
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                        })?
                        .and_then(|e| e.parent_id);
                    let mut depth = 0_usize;
                    while let Some(pid) = current {
                        if depth >= 64 {
                            break;
                        }
                        depth += 1;
                        if let Some(entry) =
                            catalog_get(conn, &oid, &ck, pid.as_str()).map_err(|e| {
                                crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                            })?
                        {
                            current = entry.parent_id.clone();
                            chain.push(entry);
                        } else {
                            break;
                        }
                    }
                    Ok(chain)
                })
                .await
                .map_err(open_err)
        })
    }

    fn by_owner<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        owner_id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let ck = catalog_key.to_owned();
        let owner = owner_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT entry_id, code, title, parent_id, owner_id, is_folder, fields_json, active
                             FROM sdk_custom_catalogs
                             WHERE org_id = ?1 AND catalog_key = ?2 AND owner_id = ?3
                             ORDER BY code ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid, ck, owner], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                                r.get::<_, Option<String>>(4)?,
                                r.get::<_, i64>(5)?,
                                r.get::<_, String>(6)?,
                                r.get::<_, i64>(7)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok((ck, res))
                })
                .await
                .map_err(open_err)?;
            rows.1
                .into_iter()
                .map(|(eid, code, title, pid, oid_s, is_folder, fj, active)| {
                    decode_catalog_entry(
                        &rows.0, eid, code, title, pid, oid_s, is_folder, fj, active,
                    )
                })
                .collect()
        })
    }
}

impl DocumentStorePort for SqliteDocumentStore {
    fn get_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<DocumentRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let did = doc_id.as_str().to_owned();
        Box::pin(async move {
            self.host
                .with_reader(move |conn| {
                    doc_get(conn, &oid, &did).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }

    fn save_draft<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: DocumentDraft,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let rec = doc_save_draft(tx.conn().map_err(open_err)?, &oid, &draft)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let rec = doc_transition_status(tx.conn().map_err(open_err)?, &oid, &transition)?;
            tx.commit().map_err(open_err)?;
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
            self.host
                .with_reader(move |conn| {
                    doc_query(conn, &oid, &query).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }

    fn link_documents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        link: DocumentLinkRecord,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            doc_link(tx.conn().map_err(open_err)?, &oid, &link)?;
            tx.commit().map_err(open_err)?;
            Ok(())
        })
    }

    fn list_links<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentLinkRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let did = source_doc_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT source_doc_id, target_module, target_entity_id, relation
                             FROM sdk_document_links WHERE org_id = ?1 AND source_doc_id = ?2 ORDER BY seq ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid, did], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            rows.into_iter()
                .map(|(s, m, t, rel)| {
                    Ok(DocumentLinkRecord {
                        source_id: parse_doc_id(&s)?,
                        link_name: rel,
                        target_entity: m,
                        target_id: t.parse().map_err(open_err)?,
                    })
                })
                .collect()
        })
    }
}

impl DocumentDerivationPort for SqliteDocumentDerivationStore {
    fn record_derivation<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        link: DocumentDerivationLink,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            deriv_record(tx.conn().map_err(open_err)?, &oid, &link)?;
            tx.commit().map_err(open_err)?;
            Ok(())
        })
    }

    fn list_children<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        parent_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentDerivationLink>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let pid = parent_doc_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT parent_doc_id, child_doc_id, relation, target_ref
                             FROM sdk_document_derivations WHERE org_id = ?1 AND parent_doc_id = ?2 ORDER BY seq ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid, pid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            rows.into_iter()
                .map(|(p, c, r, t)| {
                    Ok(DocumentDerivationLink {
                        parent_doc_id: parse_doc_id(&p)?,
                        child_doc_id: parse_doc_id(&c)?,
                        relation: r,
                        target_ref: t,
                    })
                })
                .collect()
        })
    }

    fn list_parents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        child_doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentDerivationLink>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let cid = child_doc_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT parent_doc_id, child_doc_id, relation, target_ref
                             FROM sdk_document_derivations WHERE org_id = ?1 AND child_doc_id = ?2 ORDER BY seq ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid, cid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, Option<String>>(3)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            rows.into_iter()
                .map(|(p, c, r, t)| {
                    Ok(DocumentDerivationLink {
                        parent_doc_id: parse_doc_id(&p)?,
                        child_doc_id: parse_doc_id(&c)?,
                        relation: r,
                        target_ref: t,
                    })
                })
                .collect()
        })
    }

    fn find_journal_for_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        doc_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<JournalEntryId>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let did = doc_id.as_str().to_owned();
        Box::pin(async move {
            let res: Option<String> = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT journal_entry_id FROM sdk_journal_entries
                         WHERE org_id = ?1 AND source_document_id = ?2 AND reverses_journal_id IS NULL ORDER BY rowid DESC LIMIT 1",
                        params![oid, did],
                        |r| r.get(0),
                    )
                    .optional()
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })
                })
                .await
                .map_err(open_err)?;
            res.map(|s| parse_jrn_id(&s)).transpose()
        })
    }
}

impl LedgerPostingPort for SqliteLedgerStore {
    fn post_journal<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: JournalPostRequest,
    ) -> BoxFuture<'a, Result<JournalPostReceipt, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            ops::check_period_open(conn, &oid, &doc_cas::period_key(request.economic_date))?;
            let receipt = ledger_post(conn, &oid, &request, None)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            ops::check_period_open(conn, &oid, &doc_cas::period_key(reversal_date))?;
            let receipt = ledger_reverse(conn, &oid, &eid, reversal_date, &ik)?;
            tx.commit().map_err(open_err)?;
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
            self.host
                .with_reader(move |conn| {
                    ledger_trial_balance(conn, &oid, from_date, to_date).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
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
            self.host
                .with_reader(move |conn| {
                    ledger_account_balance(conn, &oid, &acct, currency, as_of).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }
}

impl AccumulationRegisterPort for SqliteAccumulationRegister {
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            ops::check_period_open(conn, &oid, &doc_cas::period_key(economic_date))?;
            accum_record_deltas(conn, &oid, &doc_id, economic_date, &deltas)?;
            tx.commit().map_err(open_err)?;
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            ops::check_period_open(conn, &oid, &doc_cas::period_key(reversal_date))?;
            accum_reverse_deltas(conn, &oid, &doc_id, reversal_date)?;
            tx.commit().map_err(open_err)?;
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
            self.host
                .with_reader(move |conn| {
                    accum_query_balances(conn, &oid, &query).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }

    fn query_turnovers<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationTurnoverRow>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            self.host
                .with_reader(move |conn| {
                    accum_query_turnovers(conn, &oid, &query).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }

    fn query_balances_and_turnovers<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationBalanceTurnoverRow>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            self.host
                .with_reader(move |conn| {
                    accum_query_balances_and_turnovers(conn, &oid, &query).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }
}

impl InfoRegisterPort for SqliteInfoRegister {
    fn write_record<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        write: aifina_sdk_workflow::InfoRegisterWrite,
    ) -> BoxFuture<'a, Result<InfoRegisterEntry, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let rec = info_write(tx.conn().map_err(open_err)?, &oid, &write)?;
            tx.commit().map_err(open_err)?;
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
            let all = self
                .host
                .with_reader(move |conn| {
                    info_load_all(conn, &oid, &query, Some(query.as_of)).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)?;
            let mut latest: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for entry in all {
                latest.insert(ops::dim_key(&entry.dimensions), entry);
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
        let as_of = query.as_of;
        Box::pin(async move {
            let all = self
                .host
                .with_reader(move |conn| {
                    info_load_all(conn, &oid, &query, None).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)?;
            let mut earliest: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for entry in all {
                if entry.valid_from < as_of {
                    continue;
                }
                earliest
                    .entry(ops::dim_key(&entry.dimensions))
                    .or_insert(entry);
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
                as_of: BusinessDate::new(2999, 12, 31).map_err(open_err)?,
                dimension_filter,
            };
            self.host
                .with_reader(move |conn| {
                    info_load_all(conn, &oid, &q, None).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
        })
    }
}

impl CalculationRegisterPort for SqliteCalculationRegister {
    fn write_calculation<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        record: CalculationRegisterRecord,
    ) -> BoxFuture<'a, Result<CalculationRegisterRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let rec = calc_write(tx.conn().map_err(open_err)?, &oid, &record)?;
            tx.commit().map_err(open_err)?;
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
        let oid = ctx.org_id.as_str().to_owned();
        let rk = register_key.to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT record_id, source_document_id, calc_kind, action_period_start,
                                    action_period_end, base_period_start, base_period_end,
                                    is_reversal, dimensions_json, amount_minor, currency
                             FROM sdk_calc_register
                             WHERE org_id = ?1 AND register_key = ?2
                               AND action_period_start <= ?3 AND action_period_end >= ?4
                             ORDER BY seq ASC",
                        )
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    let res = stmt
                        .query_map(
                            params![oid, rk, to_date.to_string(), from_date.to_string()],
                            |r| {
                                Ok((
                                    r.get::<_, String>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                    r.get::<_, String>(3)?,
                                    r.get::<_, String>(4)?,
                                    r.get::<_, Option<String>>(5)?,
                                    r.get::<_, Option<String>>(6)?,
                                    r.get::<_, i64>(7)?,
                                    r.get::<_, String>(8)?,
                                    r.get::<_, i64>(9)?,
                                    r.get::<_, String>(10)?,
                                ))
                            },
                        )
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    Ok((rk, res))
                })
                .await
                .map_err(open_err)?;
            rows.1
                .into_iter()
                .map(
                    |(rid, sdoc, kind, aps, ape, bps, bpe, rev, dims_j, amt, ccy)| {
                        Ok(CalculationRegisterRecord {
                            record_id: rid,
                            register_key: rows.0.clone(),
                            source_document_id: parse_doc_id(&sdoc)?,
                            calc_kind: kind,
                            action_period_start: parse_date(&aps)?,
                            action_period_end: parse_date(&ape)?,
                            base_period_start: bps.as_deref().map(parse_date).transpose()?,
                            base_period_end: bpe.as_deref().map(parse_date).transpose()?,
                            is_reversal: rev != 0,
                            dimensions: serde_json::from_str(&dims_j).map_err(open_err)?,
                            amount: Money::new(amt, parse_ccy(&ccy)?).map_err(open_err)?,
                        })
                    },
                )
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let conn = tx.conn().map_err(open_err)?;
            let mut stmt = conn
                .prepare(
                    "SELECT record_id, calc_kind, action_period_start, action_period_end,
                            base_period_start, base_period_end, dimensions_json, amount_minor, currency
                     FROM sdk_calc_register
                     WHERE org_id = ?1 AND register_key = ?2 AND source_document_id = ?3 AND is_reversal = 0
                     ORDER BY seq ASC",
                )
                .map_err(open_err)?;
            let rows: Vec<_> = stmt
                .query_map(params![oid, rk, sdoc], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<String>>(4)?,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, i64>(7)?,
                        r.get::<_, String>(8)?,
                    ))
                })
                .map_err(open_err)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(open_err)?;
            drop(stmt);
            let mut created = Vec::with_capacity(rows.len());
            for (rid, kind, aps, ape, bps, bpe, dims_j, amt, ccy) in rows {
                let neg = amt
                    .checked_neg()
                    .ok_or_else(|| bad_req("calculation reversal overflow"))?;
                let rec = CalculationRegisterRecord {
                    record_id: format!("{rid}:rev"),
                    register_key: rk.clone(),
                    source_document_id: parse_doc_id(&sdoc)?,
                    calc_kind: kind,
                    action_period_start: parse_date(&aps)?,
                    action_period_end: parse_date(&ape)?,
                    base_period_start: bps.as_deref().map(parse_date).transpose()?,
                    base_period_end: bpe.as_deref().map(parse_date).transpose()?,
                    is_reversal: true,
                    dimensions: serde_json::from_str(&dims_j).map_err(open_err)?,
                    amount: Money::new(neg, parse_ccy(&ccy)?).map_err(open_err)?,
                };
                created.push(calc_write(conn, &oid, &rec)?);
            }
            tx.commit().map_err(open_err)?;
            Ok(created)
        })
    }
}

impl SettingsStorePort for SqliteSettingsStore {
    fn get_setting<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        key: &'a str,
    ) -> BoxFuture<'a, Result<Option<SettingRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let k = key.to_owned();
        Box::pin(async move {
            self.host
                .with_reader(move |conn| {
                    settings_get(conn, &oid, &k).map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.detail)
                    })
                })
                .await
                .map_err(open_err)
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
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let rec = settings_set(
                tx.conn().map_err(open_err)?,
                &oid,
                &k,
                &value,
                expected_version,
                now_ms,
            )?;
            tx.commit().map_err(open_err)?;
            Ok(rec)
        })
    }

    fn list_settings<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        prefix: &'a str,
    ) -> BoxFuture<'a, Result<Vec<SettingRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let pref = prefix.to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT setting_key, value_json, version, updated_at_ms
                             FROM sdk_settings WHERE org_id = ?1 ORDER BY setting_key ASC",
                        )
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, i64>(3)?,
                            ))
                        })
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            let mut out = Vec::new();
            for (k, vj, ver, ts) in rows {
                if k.starts_with(&pref) {
                    out.push(SettingRecord {
                        key: k,
                        value: serde_json::from_str(&vj).map_err(open_err)?,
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

impl OutboxPublisherPort for SqliteOutboxPublisher {
    fn enqueue_outbox<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        event: EventEnvelope,
    ) -> BoxFuture<'a, Result<String, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let id = outbox_enqueue(tx.conn().map_err(open_err)?, &oid, &event)?;
            tx.commit().map_err(open_err)?;
            Ok(id)
        })
    }
}

impl SqliteDomainTxManager {
    async fn commit_atomic_inner(
        &self,
        ctx: &TenantCtx,
        tx_plan: PostingTransaction,
    ) -> Result<DomainTxReceipt, ProblemDetails> {
        let oid = ctx.org_id.as_str().to_owned();
        tx_plan.validate_document_ops()?;
        // Single BEGIN IMMEDIATE transaction: any Err drops `tx` -> automatic ROLLBACK!
        let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
        let conn = tx.conn().map_err(open_err)?;

        for period in doc_cas::posting_periods(&tx_plan) {
            ops::check_period_open(conn, &oid, &period)?;
        }
        let mut receipt = DomainTxReceipt::default();
        if let Some(draft) = &tx_plan.upsert_document {
            let doc = doc_save_draft(conn, &oid, draft)?;
            if draft.expected_version.is_none() {
                let ev = kernel_events::build_kernel_event(
                    ctx,
                    kernel_events::EVT_DOC_CREATED,
                    format!("doc-created-{}", doc.id),
                    &json!({ "documentId": doc.id.to_string(), "docKind": doc.doc_kind }),
                )?;
                outbox_enqueue(conn, &oid, &ev)?;
                receipt.outbox_enqueued += 1;
            }
            receipt.document = Some(doc);
        }
        if let Some(transition) = &tx_plan.transition_status {
            let doc = doc_transition_status(conn, &oid, transition)?;
            if let Some(ev) = doc_cas::fallback_transition_event(ctx, &doc, &tx_plan.outbox_events)?
            {
                outbox_enqueue(conn, &oid, &ev)?;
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
            let jrn = ledger_post(conn, &oid, &req, None)?;
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_LEDGER_JOURNAL_POSTED,
                doc_cas::journal_event_key(format!("jrn-posted-{idem}"), &jrn.journal_entry_id),
                &json!({ "journalEntryId": jrn.journal_entry_id.to_string(), "sourceDocumentId": doc_id.to_string() }),
            )?;
            outbox_enqueue(conn, &oid, &ev)?;
            receipt.outbox_enqueued += 1;
            receipt.journal_entry_id = Some(jrn.journal_entry_id);
        }
        if let Some((ref jrn_id, rev_date, ref idem)) = tx_plan.journal_reversal {
            let rev = ledger_reverse(conn, &oid, jrn_id, rev_date, idem)?;
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_LEDGER_JOURNAL_REVERSED,
                doc_cas::journal_event_key(format!("jrn-reversed-{idem}"), &rev.journal_entry_id),
                &json!({ "journalEntryId": rev.journal_entry_id.to_string(), "reversesJournalId": jrn_id.to_string() }),
            )?;
            outbox_enqueue(conn, &oid, &ev)?;
            receipt.outbox_enqueued += 1;
            receipt.journal_entry_id = Some(rev.journal_entry_id);
        }
        for (doc_id, rev_date) in &tx_plan.accumulation_reversals {
            accum_reverse_deltas(conn, &oid, doc_id, *rev_date)?;
        }
        for (doc_id, edate, deltas) in &tx_plan.accumulation_deltas {
            accum_record_deltas(conn, &oid, doc_id, *edate, deltas)?;
            let ev = kernel_events::build_kernel_event(
                ctx,
                kernel_events::EVT_REGISTER_MOVEMENT_RECORDED,
                format!("reg-mov-{doc_id}-{}", receipt.accumulation_batches),
                &json!({ "sourceDocumentId": doc_id.to_string(), "count": deltas.len() }),
            )?;
            outbox_enqueue(conn, &oid, &ev)?;
            receipt.outbox_enqueued += 1;
            receipt.accumulation_batches += 1;
        }
        for iw in &tx_plan.info_writes {
            info_write(conn, &oid, iw)?;
            receipt.info_written += 1;
        }
        for cw in &tx_plan.calculation_writes {
            calc_write(conn, &oid, cw)?;
            receipt.calculations_written += 1;
        }
        for link in &tx_plan.document_links {
            doc_link(conn, &oid, link)?;
        }
        for dlink in &tx_plan.derivation_links {
            deriv_record(conn, &oid, dlink)?;
        }
        for ev in &tx_plan.outbox_events {
            outbox_enqueue(conn, &oid, ev)?;
            receipt.outbox_enqueued += 1;
        }
        tx.commit().map_err(open_err)?;
        Ok(receipt)
    }
}

impl DomainTxManagerPort for SqliteDomainTxManager {
    fn commit_atomic<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        tx_plan: PostingTransaction,
    ) -> BoxFuture<'a, Result<DomainTxReceipt, ProblemDetails>> {
        Box::pin(self.commit_atomic_inner(ctx, tx_plan))
    }
}

/// Pure integer tax calculation adapter (no in-memory state).
#[derive(Debug, Default, Clone, Copy)]
pub struct SqliteTaxCalculator;

impl TaxCalculationPort for SqliteTaxCalculator {
    fn compute_line_tax<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        input: TaxLineInput,
    ) -> BoxFuture<'a, Result<TaxLineResult, ProblemDetails>> {
        Box::pin(async move {
            let scaled = apply_rational_rate(input.amount.minor, input.rate, input.rounding)
                .map_err(open_err)?;
            if input.inclusive {
                let one_plus = RationalRate::new(
                    input
                        .rate
                        .num()
                        .checked_add(input.rate.den())
                        .ok_or_else(|| bad_req("tax rate overflow"))?,
                    input.rate.den(),
                )
                .map_err(open_err)?;
                let inv = RationalRate::new(one_plus.den(), one_plus.num()).map_err(open_err)?;
                let net_minor = apply_rational_rate(input.amount.minor, inv, input.rounding)
                    .map_err(open_err)?;
                let tax_minor = input
                    .amount
                    .minor
                    .checked_sub(net_minor)
                    .ok_or_else(|| bad_req("tax subtraction overflow"))?;
                Ok(TaxLineResult {
                    net: Money::new(net_minor, input.amount.currency).map_err(open_err)?,
                    tax: Money::new(tax_minor, input.amount.currency).map_err(open_err)?,
                    gross: input.amount,
                })
            } else {
                let tax = Money::new(scaled, input.amount.currency).map_err(open_err)?;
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
                default_rate: RationalRate::new(20, 100).map_err(open_err)?,
                currency: CurrencyCode::RUB,
            })
        })
    }
}

impl TreasuryPort for SqliteTreasuryStore {
    fn create_payment_request<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: PaymentRequestDraft,
    ) -> BoxFuture<'a, Result<PaymentRequestRecord, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let tx = self.host.begin_immediate_write().await.map_err(open_err)?;
            let pid = PaymentRequestId::generate();
            tx.conn()
                .map_err(open_err)?
                .execute(
                    "INSERT INTO sdk_treasury_payments
                        (org_id, payment_id, party_id, amount_minor, currency, due_date,
                         budget_line_key, purpose, status)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'draft')",
                    params![
                        oid,
                        pid.as_str(),
                        draft.party_id.as_str(),
                        draft.amount.minor,
                        draft.amount.currency.as_str(),
                        draft.due_date.to_string(),
                        draft.budget_code,
                        draft.purpose,
                    ],
                )
                .map_err(open_err)?;
            tx.commit().map_err(open_err)?;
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
        let oid = ctx.org_id.as_str().to_owned();
        let blk = budget_line_key.to_owned();
        let pk = period_key.to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT limit_minor, committed_minor, currency FROM sdk_treasury_budgets
                         WHERE org_id = ?1 AND budget_line_key = ?2 AND period_key = ?3",
                        params![oid, blk, pk],
                        |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, i64>(1)?,
                                r.get::<_, String>(2)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })
                })
                .await
                .map_err(open_err)?;
            row.map(|(lim, com, ccy_s)| {
                let ccy = parse_ccy(&ccy_s)?;
                let avail = lim
                    .checked_sub(com)
                    .ok_or_else(|| bad_req("budget arithmetic overflow"))?;
                Ok(BudgetLimitSnapshot {
                    budget_code: budget_line_key.to_owned(),
                    period: period_key.to_owned(),
                    limit_amount: Money::new(lim, ccy).map_err(open_err)?,
                    consumed_amount: Money::new(com, ccy).map_err(open_err)?,
                    remaining_amount: Money::new(avail, ccy).map_err(open_err)?,
                })
            })
            .transpose()
        })
    }

    fn list_payment_requests<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<PaymentRequestRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT payment_id, party_id, amount_minor, currency, due_date,
                                    budget_line_key, purpose, status
                             FROM sdk_treasury_payments WHERE org_id = ?1 ORDER BY due_date DESC",
                        )
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, String>(6)?,
                                r.get::<_, String>(7)?,
                            ))
                        })
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| {
                            crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                        })?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            let out = rows
                .into_iter()
                .map(|(pid, party, amt, ccy, dd, blk, purp, st)| {
                    Ok(PaymentRequestRecord {
                        id: pid.parse().map_err(open_err)?,
                        source_document_id: None,
                        party_id: parse_party_id(&party)?,
                        amount: Money::new(amt, parse_ccy(&ccy)?).map_err(open_err)?,
                        due_date: parse_date(&dd)?,
                        budget_code: blk,
                        status: st,
                        purpose: purp,
                    })
                })
                .collect::<Result<Vec<_>, ProblemDetails>>()?;
            Ok(out)
        })
    }
}

impl AssetDirectoryPort for SqliteAssetDirectory {
    fn get_asset<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        asset_id: &'a AssetId,
    ) -> BoxFuture<'a, Result<Option<AssetRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        let aid = asset_id.as_str().to_owned();
        Box::pin(async move {
            let row = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT asset_id, inventory_number, name, initial_cost_minor,
                                accumulated_depr_minor, currency, commissioned_on, useful_life_months, active
                         FROM sdk_assets WHERE org_id = ?1 AND asset_id = ?2",
                        params![oid, aid],
                        |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, i64>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, String>(6)?,
                                r.get::<_, i64>(7)?,
                                r.get::<_, i64>(8)?,
                            ))
                        },
                    )
                    .optional()
                    .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))
                })
                .await
                .map_err(open_err)?;
            row.map(decode_asset).transpose()
        })
    }

    fn list_assets<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AssetRecord>, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    let mut stmt = conn
                        .prepare(
                            "SELECT asset_id, inventory_number, name, initial_cost_minor,
                                    accumulated_depr_minor, currency, commissioned_on, useful_life_months, active
                             FROM sdk_assets WHERE org_id = ?1 ORDER BY inventory_number ASC",
                        )
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    let res = stmt
                        .query_map(params![oid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, i64>(3)?,
                                r.get::<_, i64>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, String>(6)?,
                                r.get::<_, i64>(7)?,
                                r.get::<_, i64>(8)?,
                            ))
                        })
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?
                        .collect::<Result<Vec<_>, _>>()
                        .map_err(|e| crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string()))?;
                    Ok(res)
                })
                .await
                .map_err(open_err)?;
            rows.into_iter().map(decode_asset).collect()
        })
    }
}

fn decode_asset(
    row: (String, String, String, i64, i64, String, String, i64, i64),
) -> Result<AssetRecord, ProblemDetails> {
    let (id, inv, name, init, depr, ccy_s, comm, ulm, active) = row;
    let ccy = parse_ccy(&ccy_s)?;
    let nbv = init
        .checked_sub(depr)
        .ok_or_else(|| bad_req("asset net book value overflow"))?;
    let _ = (ulm, active);
    Ok(AssetRecord {
        asset_id: id.parse().map_err(open_err)?,
        inventory_number: inv,
        title: name,
        initial_cost: Money::new(init, ccy).map_err(open_err)?,
        accumulated_depreciation: Money::new(depr, ccy).map_err(open_err)?,
        net_book_value: Money::new(nbv, ccy).map_err(open_err)?,
        commissioned_on: parse_date(&comm)?,
    })
}

impl ReportQueryPort for SqliteReportEngine {
    fn run_report<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: ReportQueryRequest,
    ) -> BoxFuture<'a, Result<ReportResultSet, ProblemDetails>> {
        let oid = ctx.org_id.as_str().to_owned();
        Box::pin(async move {
            let rows = self
                .host
                .with_reader(move |conn| {
                    ledger_trial_balance(conn, &oid, request.from_date, request.to_date).map_err(
                        |e| crate::standalone_db_opener::SqliteOpenError::Backend(e.detail),
                    )
                })
                .await
                .map_err(open_err)?;
            let mut result_rows = Vec::with_capacity(rows.len());
            for r in rows {
                let mut cells = BTreeMap::new();
                cells.insert("account".to_owned(), ReportCellValue::Text(r.account_code));
                cells.insert("debit".to_owned(), ReportCellValue::Money(r.debit_turnover));
                cells.insert(
                    "credit".to_owned(),
                    ReportCellValue::Money(r.credit_turnover),
                );
                cells.insert("balance".to_owned(), ReportCellValue::Money(r.net_balance));
                result_rows.push(ReportResultRow { cells });
            }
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
        let oid = ctx.org_id.as_str().to_owned();
        let key = spec.primary.entity_key.clone();
        let report_key = spec.query_key.clone();
        Box::pin(async move {
            let key_q = key.clone();
            let count: i64 = self
                .host
                .with_reader(move |conn| {
                    conn.query_row(
                        "SELECT COUNT(*) FROM sdk_accum_movements WHERE org_id = ?1 AND register_key = ?2",
                        params![oid, key_q],
                        |r| r.get(0),
                    )
                    .map_err(|e| {
                        crate::standalone_db_opener::SqliteOpenError::Backend(e.to_string())
                    })
                })
                .await
                .map_err(open_err)?;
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

/// Real [`PrintFormPort`] backed by `aifina-render` (`Typst 0.15.1` PDF/A and `rust_xlsxwriter`).
#[derive(Debug, Default, Clone)]
pub struct SqlitePrintRenderer;

impl PrintFormPort for SqlitePrintRenderer {
    fn render_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: PrintRenderRequest,
    ) -> BoxFuture<'a, Result<PrintRenderReceipt, ProblemDetails>> {
        Box::pin(async move {
            let renderer = aifina_render::TypstDocumentRenderAdapter::new();
            let bytes = match request.format {
                aifina_sdk::erp_sdk_metadata::PrintOutputFormat::Xlsx => {
                    let spec = TabularExportSpec {
                        org_id: ctx.org_id.clone(),
                        sheet_title: request.template_key.clone(),
                        column_headers: vec!["field".to_owned(), "value".to_owned()],
                        include_subtotal_formulas: false,
                    };
                    let rows = vec![
                        vec!["documentId".to_owned(), request.document_id.to_string()],
                        vec!["templateKey".to_owned(), request.template_key.clone()],
                        vec!["orgId".to_owned(), ctx.org_id.as_str().to_owned()],
                    ];
                    renderer.export_tabular_xlsx(&spec, &rows).await?
                }
                _ => {
                    let payload = json!({
                        "operationId": request.document_id.to_string(),
                        "templateKey": request.template_key,
                        "orgId": ctx.org_id.as_str(),
                        "params": request.params,
                    });
                    let jcs = aifina_core::canonicalize_jcs_string(&payload).map_err(open_err)?;
                    let artifact = renderer
                        .render_statutory_pdf(&StatutoryPdfRenderRequest {
                            org_id: ctx.org_id.clone(),
                            template: StatutoryFormTemplate::GenericTable,
                            canonical_payload_jcs: jcs,
                            embedded_xml_bytes: None,
                            pdf_a3u_hybrid: false,
                        })
                        .await?;
                    artifact.pdf_bytes
                }
            };
            let sha256_hex = hex::encode(Sha256::digest(&bytes));
            let size_bytes = u64::try_from(bytes.len()).unwrap_or(0);
            Ok(PrintRenderReceipt {
                artifact_ref: format!(
                    "render://{}/{}/{}",
                    ctx.org_id.as_str(),
                    request.template_key,
                    request.document_id
                ),
                format: request.format,
                sha256_hex,
                size_bytes,
            })
        })
    }
}
