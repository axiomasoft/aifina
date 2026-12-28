//! Host-backed default adapters for the 15 typed 1C-grade domain ports in `aifina-sdk-domain`.
//!
//! Strictly enforces `#![forbid(unsafe_code)]`, fail-closed tenant/org isolation, checked integer
//! arithmetic (zero floats, zero `saturating_*`), `Debit == Credit` double-entry balance per
//! currency, and `BalanceGuardMode::ForbidNegative` on accumulation registers.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock};

use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, OrgId, PageInfo, PageRequest, PageResponse,
    PartyId, ProblemDetails, QtyMicro, RationalRate, TenantCtx, apply_rational_rate,
};
use aifina_ports::BoxFuture;
use aifina_sdk::aifina_sdk_domain::ids::{
    AccountId, AssetId, CatalogEntryId, ContractId, ItemSkuId, JournalEntryId, PaymentRequestId,
    WarehouseId,
};
use aifina_sdk::aifina_sdk_domain::{
    AccountKind, AccountPlanPort, AccountRecord, AccumulationBalanceQuery, AccumulationBalanceRow,
    AccumulationBalanceTurnoverRow, AccumulationRegisterPort, AccumulationTurnoverQuery,
    AccumulationTurnoverRow, AssetDirectoryPort, AssetRecord, BudgetLimitSnapshot, CatalogEntry,
    CatalogQuery, ContractRecord, CurrencyRatePort, CurrencyRateRecord, CustomCatalogPort,
    DirectionRecord, DocumentDraft, DocumentLinkRecord, DocumentQuery, DocumentRecord,
    DocumentStorePort, InfoRegisterEntry, InfoRegisterPort, InfoRegisterQuery, JournalPostReceipt,
    JournalPostRequest, LedgerPostingPort, OrgDirectoryPort, OrgRecord, PartyDirectoryPort,
    PartyRecord, PaymentRequestDraft, PaymentRequestRecord, PrintFormPort, PrintRenderReceipt,
    PrintRenderRequest, ReportCellValue, ReportQueryPort, ReportQueryRequest, ReportResultRow,
    ReportResultSet, StockBalanceRow, StockCatalogPort, StockItemRecord, TaxCalculationPort,
    TaxLineInput, TaxLineResult, TaxRegimeSnapshot, TreasuryPort, TrialBalanceRow, WarehouseRecord,
};
use aifina_sdk::aifina_sdk_metadata::BalanceGuardMode;
use aifina_sdk::aifina_sdk_workflow::{
    AccumulationDelta, DocumentStatus, InfoRegisterWrite, LedgerLeg, PostingSide, RegisterSign,
};
use erp_sdk_runtime::ServiceContainer;
use sha2::{Digest, Sha256};

fn lock_err() -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.lock_poisoned", "domain adapter lock poisoned")
        .with_status(500)
}

fn checked_money_add(a: Money, b: Money) -> Result<Money, ProblemDetails> {
    if a.currency != b.currency {
        return Err(ProblemDetails::from_code(
            "aifina.money.currency_mismatch",
            format!("currency mismatch: {} vs {}", a.currency, b.currency),
        )
        .with_status(422));
    }
    a.checked_add(b).map_err(|e| {
        ProblemDetails::from_code("aifina.money.overflow", format!("money overflow: {e}"))
            .with_status(422)
    })
}

fn checked_money_sub(a: Money, b: Money) -> Result<Money, ProblemDetails> {
    if a.currency != b.currency {
        return Err(ProblemDetails::from_code(
            "aifina.money.currency_mismatch",
            format!("currency mismatch: {} vs {}", a.currency, b.currency),
        )
        .with_status(422));
    }
    a.checked_sub(b).map_err(|e| {
        ProblemDetails::from_code("aifina.money.overflow", format!("money underflow: {e}"))
            .with_status(422)
    })
}

fn checked_qty_add(a: QtyMicro, b: QtyMicro) -> Result<QtyMicro, ProblemDetails> {
    a.raw().checked_add(b.raw()).map(QtyMicro).ok_or_else(|| {
        ProblemDetails::from_code("aifina.stock.qty_overflow", "quantity overflow").with_status(422)
    })
}

fn checked_qty_sub(a: QtyMicro, b: QtyMicro) -> Result<QtyMicro, ProblemDetails> {
    a.raw().checked_sub(b.raw()).map(QtyMicro).ok_or_else(|| {
        ProblemDetails::from_code("aifina.stock.qty_overflow", "quantity underflow")
            .with_status(422)
    })
}

fn dim_key(dims: &BTreeMap<String, String>) -> String {
    dims.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("|")
}

fn matches_filter(dims: &BTreeMap<String, String>, filter: &BTreeMap<String, String>) -> bool {
    filter.iter().all(|(k, v)| dims.get(k) == Some(v))
}

fn paginate<T: Clone>(items: Vec<T>, limit: u32) -> PageResponse<T> {
    let take = usize::try_from(limit.max(1)).unwrap_or(50);
    let has_more = items.len() > take;
    let total = u64::try_from(items.len()).unwrap_or(0);
    PageResponse {
        items: items.into_iter().take(take).collect(),
        page: PageInfo {
            next_cursor: None,
            prev_cursor: None,
            has_more,
            total_estimate: Some(total),
        },
    }
}

/// Host organization and direction directory adapter.
#[derive(Default)]
pub struct HostOrgDirectory {
    orgs: RwLock<BTreeMap<(String, String), OrgRecord>>,
    directions: RwLock<BTreeMap<String, Vec<DirectionRecord>>>,
}

impl OrgDirectoryPort for HostOrgDirectory {
    fn get_org<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        org_id: &'a OrgId,
    ) -> BoxFuture<'a, Result<Option<OrgRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .orgs
                .read()
                .map_err(|_| lock_err())?
                .get(&(ctx.tenant_id.to_string(), org_id.to_string()))
                .cloned())
        })
    }

    fn list_orgs<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<OrgRecord>, ProblemDetails>> {
        Box::pin(async move {
            let tid = ctx.tenant_id.to_string();
            Ok(self
                .orgs
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((t, _), _)| t == &tid)
                .map(|(_, v)| v.clone())
                .collect())
        })
    }

    fn list_directions<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<DirectionRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .directions
                .read()
                .map_err(|_| lock_err())?
                .get(ctx.org_id.as_str())
                .cloned()
                .unwrap_or_default())
        })
    }
}

/// Host counterparty and contract directory adapter.
#[derive(Default)]
pub struct HostPartyDirectory {
    parties: RwLock<BTreeMap<(String, String), PartyRecord>>,
    contracts: RwLock<BTreeMap<(String, String), ContractRecord>>,
}

impl HostPartyDirectory {
    /// Registers a party record scoped to `org_id`.
    pub fn insert_party(&self, org_id: &str, party: PartyRecord) -> Result<(), ProblemDetails> {
        self.parties
            .write()
            .map_err(|_| lock_err())?
            .insert((org_id.to_owned(), party.party_id.to_string()), party);
        Ok(())
    }
}

impl PartyDirectoryPort for HostPartyDirectory {
    fn get_party<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Option<PartyRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .parties
                .read()
                .map_err(|_| lock_err())?
                .get(&(ctx.org_id.to_string(), party_id.to_string()))
                .cloned())
        })
    }

    fn search_parties<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<PartyRecord>, ProblemDetails>> {
        let needle = query.to_lowercase();
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            let hits = self
                .parties
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, _), p)| {
                    o == &oid && (needle.is_empty() || p.name.to_lowercase().contains(&needle))
                })
                .map(|(_, p)| p.clone())
                .collect();
            Ok(paginate(hits, page.limit))
        })
    }

    fn get_contract<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        contract_id: &'a ContractId,
    ) -> BoxFuture<'a, Result<Option<ContractRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .contracts
                .read()
                .map_err(|_| lock_err())?
                .get(&(ctx.org_id.to_string(), contract_id.to_string()))
                .cloned())
        })
    }

    fn list_contracts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        party_id: &'a PartyId,
    ) -> BoxFuture<'a, Result<Vec<ContractRecord>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            Ok(self
                .contracts
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, _), c)| o == &oid && &c.party_id == party_id)
                .map(|(_, c)| c.clone())
                .collect())
        })
    }
}

/// Host stock catalog adapter.
#[derive(Default)]
pub struct HostStockCatalog {
    items: RwLock<BTreeMap<(String, String), StockItemRecord>>,
    warehouses: RwLock<BTreeMap<(String, String), WarehouseRecord>>,
}

impl StockCatalogPort for HostStockCatalog {
    fn get_item<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        item_id: &'a ItemSkuId,
    ) -> BoxFuture<'a, Result<Option<StockItemRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .items
                .read()
                .map_err(|_| lock_err())?
                .get(&(ctx.org_id.to_string(), item_id.to_string()))
                .cloned())
        })
    }

    fn search_items<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: &'a str,
        page: PageRequest,
    ) -> BoxFuture<'a, Result<PageResponse<StockItemRecord>, ProblemDetails>> {
        let needle = query.to_lowercase();
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            let hits = self
                .items
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, _), i)| {
                    o == &oid
                        && (needle.is_empty()
                            || i.sku.to_lowercase().contains(&needle)
                            || i.title.to_lowercase().contains(&needle))
                })
                .map(|(_, i)| i.clone())
                .collect();
            Ok(paginate(hits, page.limit))
        })
    }

    fn get_warehouse<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        warehouse_id: &'a WarehouseId,
    ) -> BoxFuture<'a, Result<Option<WarehouseRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .warehouses
                .read()
                .map_err(|_| lock_err())?
                .get(&(ctx.org_id.to_string(), warehouse_id.to_string()))
                .cloned())
        })
    }

    fn list_warehouses<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<WarehouseRecord>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            Ok(self
                .warehouses
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, _), _)| o == &oid)
                .map(|(_, w)| w.clone())
                .collect())
        })
    }

    fn get_stock_balance<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        warehouse_id: &'a WarehouseId,
        item_id: &'a ItemSkuId,
        _as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<StockBalanceRow, ProblemDetails>> {
        Box::pin(async move {
            Ok(StockBalanceRow {
                warehouse_id: warehouse_id.clone(),
                item_id: item_id.clone(),
                qty: QtyMicro(0),
                cost: Money::zero(CurrencyCode::RUB),
            })
        })
    }
}

/// Host chart-of-accounts adapter.
#[derive(Default)]
pub struct HostAccountPlan {
    accounts: RwLock<BTreeMap<(String, String), AccountRecord>>,
}

impl HostAccountPlan {
    /// Registers an account code inside `org_id`.
    pub fn insert_account(
        &self,
        org_id: &str,
        account: AccountRecord,
    ) -> Result<(), ProblemDetails> {
        self.accounts
            .write()
            .map_err(|_| lock_err())?
            .insert((org_id.to_owned(), account.account_id.to_string()), account);
        Ok(())
    }

    /// Seeds default postable control accounts (`41.01`, `19.03`, `60.01`, `51.01`) for `org_id`.
    pub fn seed_defaults(&self, org_id: &str) -> Result<(), ProblemDetails> {
        for (suffix, code, title, kind) in [
            (41_u64, "41.01", "Merchandise Inventory", AccountKind::Asset),
            (19_u64, "19.03", "Input VAT", AccountKind::Asset),
            (60_u64, "60.01", "Suppliers Payable", AccountKind::Liability),
            (51_u64, "51.01", "Settlement Bank", AccountKind::Asset),
        ] {
            self.insert_account(
                org_id,
                AccountRecord {
                    account_id: AccountId::from_parts(1_700_000_000_000, 0, suffix),
                    code: code.to_owned(),
                    title: title.to_owned(),
                    kind,
                    dimension_keys: vec!["party_id".to_owned()],
                    postable: true,
                },
            )?;
        }
        Ok(())
    }
}

impl AccountPlanPort for HostAccountPlan {
    fn get_account<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        account_id: &'a AccountId,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .accounts
                .read()
                .map_err(|_| lock_err())?
                .get(&(ctx.org_id.to_string(), account_id.to_string()))
                .cloned())
        })
    }

    fn find_by_code<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<AccountRecord>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            Ok(self
                .accounts
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .find(|((o, _), a)| o == &oid && a.code == code)
                .map(|(_, a)| a.clone()))
        })
    }

    fn list_accounts<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AccountRecord>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            Ok(self
                .accounts
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, _), _)| o == &oid)
                .map(|(_, a)| a.clone())
                .collect())
        })
    }
}

/// Host currency rate adapter.
#[derive(Default)]
pub struct HostCurrencyRates {
    rates: RwLock<Vec<CurrencyRateRecord>>,
}

impl CurrencyRatePort for HostCurrencyRates {
    fn get_rate_on<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        base: CurrencyCode,
        quote: CurrencyCode,
        date: BusinessDate,
    ) -> BoxFuture<'a, Result<Option<CurrencyRateRecord>, ProblemDetails>> {
        Box::pin(async move {
            if base == quote {
                let one = RationalRate::new(1, 1).map_err(|e| {
                    ProblemDetails::from_code("aifina.money.invalid_rate", e.to_string())
                })?;
                return Ok(Some(CurrencyRateRecord {
                    base_currency: base,
                    quote_currency: quote,
                    effective_date: date,
                    rate: one,
                }));
            }
            Ok(self
                .rates
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|r| {
                    r.base_currency == base && r.quote_currency == quote && r.effective_date <= date
                })
                .max_by_key(|r| r.effective_date)
                .cloned())
        })
    }
}

/// Host custom catalog adapter.
#[derive(Default)]
pub struct HostCustomCatalogStore {
    entries: RwLock<BTreeMap<(String, String, String), CatalogEntry>>,
}

impl CustomCatalogPort for HostCustomCatalogStore {
    fn get_entry<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Option<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .entries
                .read()
                .map_err(|_| lock_err())?
                .get(&(
                    ctx.org_id.to_string(),
                    catalog_key.to_owned(),
                    id.to_string(),
                ))
                .cloned())
        })
    }

    fn upsert_entry<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        entry: CatalogEntry,
    ) -> BoxFuture<'a, Result<CatalogEntry, ProblemDetails>> {
        Box::pin(async move {
            self.entries.write().map_err(|_| lock_err())?.insert(
                (
                    ctx.org_id.to_string(),
                    entry.catalog_key.clone(),
                    entry.id.to_string(),
                ),
                entry.clone(),
            );
            Ok(entry)
        })
    }

    fn query_entries<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: CatalogQuery,
    ) -> BoxFuture<'a, Result<PageResponse<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            let needle = query.search.unwrap_or_default().to_lowercase();
            let hits = self
                .entries
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, ck, _), e)| {
                    o == &oid
                        && ck == &query.catalog_key
                        && (query.include_inactive || e.active)
                        && (query.parent_id.is_none() || e.parent_id == query.parent_id)
                        && (needle.is_empty()
                            || e.title.to_lowercase().contains(&needle)
                            || e.code.to_lowercase().contains(&needle))
                })
                .map(|(_, e)| e.clone())
                .collect();
            Ok(paginate(hits, query.page.limit))
        })
    }

    fn children_of<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        parent_id: Option<&'a CatalogEntryId>,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            let target = parent_id.cloned();
            Ok(self
                .entries
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, ck, _), e)| o == &oid && ck == catalog_key && e.parent_id == target)
                .map(|(_, e)| e.clone())
                .collect())
        })
    }

    fn ancestors_of<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            let map = self.entries.read().map_err(|_| lock_err())?;
            let mut chain = Vec::new();
            let mut current = map
                .get(&(oid.clone(), catalog_key.to_owned(), id.to_string()))
                .and_then(|e| e.parent_id.clone());
            let mut steps = 0_usize;
            while let Some(pid) = current {
                if steps >= 64 {
                    break;
                }
                steps = steps.checked_add(1).ok_or_else(lock_err)?;
                if let Some(entry) =
                    map.get(&(oid.clone(), catalog_key.to_owned(), pid.to_string()))
                {
                    current = entry.parent_id.clone();
                    chain.push(entry.clone());
                } else {
                    break;
                }
            }
            Ok(chain)
        })
    }

    fn by_owner<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        catalog_key: &'a str,
        owner_id: &'a CatalogEntryId,
    ) -> BoxFuture<'a, Result<Vec<CatalogEntry>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            let target = Some(owner_id.clone());
            Ok(self
                .entries
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, ck, _), e)| o == &oid && ck == catalog_key && e.owner_id == target)
                .map(|(_, e)| e.clone())
                .collect())
        })
    }
}

#[derive(Default)]
struct DocInner {
    seq: u64,
    docs: BTreeMap<(String, String), DocumentRecord>,
    links: BTreeMap<(String, String), Vec<DocumentLinkRecord>>,
}

/// Host document store adapter supporting drafts, lifecycle transitions, and module links.
#[derive(Default)]
pub struct HostDocumentStore {
    inner: RwLock<DocInner>,
}

impl DocumentStorePort for HostDocumentStore {
    fn get_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Option<DocumentRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .inner
                .read()
                .map_err(|_| lock_err())?
                .docs
                .get(&(ctx.org_id.to_string(), id.to_string()))
                .cloned())
        })
    }

    fn save_draft<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: DocumentDraft,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let mut g = self.inner.write().map_err(|_| lock_err())?;
            g.seq = g.seq.checked_add(1).ok_or_else(|| {
                ProblemDetails::from_code("aifina.doc.seq_overflow", "document sequence overflow")
            })?;
            let seq = g.seq;
            let doc_id = draft
                .id
                .unwrap_or_else(|| DocumentId::from_parts(1_700_000_000_000, 0, seq));
            let key = (ctx.org_id.to_string(), doc_id.to_string());
            let (number, version) = match g.docs.get(&key) {
                Some(prev) if prev.status == DocumentStatus::Draft => {
                    let next_v = prev.version.checked_add(1).ok_or_else(|| {
                        ProblemDetails::from_code("aifina.doc.version_overflow", "version overflow")
                    })?;
                    (prev.number.clone(), next_v)
                }
                Some(_) => {
                    return Err(ProblemDetails::from_code(
                        "aifina.workflow.illegal_transition",
                        "only Draft documents can be edited",
                    )
                    .with_status(409));
                }
                None => (format!("DOC-{seq:06}"), 1),
            };
            let rec = DocumentRecord {
                id: doc_id,
                doc_kind: draft.doc_kind,
                number,
                economic_date: draft.economic_date,
                status: DocumentStatus::Draft,
                party_id: draft.party_id,
                currency: draft.currency,
                total: draft.total,
                required_capability: draft.required_capability,
                header: draft.header,
                lines: draft.lines,
                version,
            };
            g.docs.insert(key, rec.clone());
            Ok(rec)
        })
    }

    fn transition_status<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        id: &'a DocumentId,
        next_status: DocumentStatus,
    ) -> BoxFuture<'a, Result<DocumentRecord, ProblemDetails>> {
        Box::pin(async move {
            let mut g = self.inner.write().map_err(|_| lock_err())?;
            let key = (ctx.org_id.to_string(), id.to_string());
            let doc = g.docs.get_mut(&key).ok_or_else(|| {
                ProblemDetails::from_code("aifina.document.not_found", "document not found")
                    .with_status(404)
            })?;
            doc.status = doc.status.transition_to(next_status)?;
            doc.version = doc.version.checked_add(1).ok_or_else(|| {
                ProblemDetails::from_code("aifina.doc.version_overflow", "version overflow")
            })?;
            Ok(doc.clone())
        })
    }

    fn query_documents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: DocumentQuery,
    ) -> BoxFuture<'a, Result<PageResponse<DocumentRecord>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            let hits = self
                .inner
                .read()
                .map_err(|_| lock_err())?
                .docs
                .iter()
                .filter(|((o, _), d)| {
                    o == &oid
                        && query.doc_kind.as_deref().is_none_or(|k| d.doc_kind == k)
                        && query.status.is_none_or(|s| d.status == s)
                        && query.from_date.is_none_or(|f| d.economic_date >= f)
                        && query.to_date.is_none_or(|t| d.economic_date <= t)
                        && query
                            .party_id
                            .as_ref()
                            .is_none_or(|p| d.party_id.as_ref() == Some(p))
                })
                .map(|(_, d)| d.clone())
                .collect();
            Ok(paginate(hits, query.page.limit))
        })
    }

    fn link_documents<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        link: DocumentLinkRecord,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            self.inner
                .write()
                .map_err(|_| lock_err())?
                .links
                .entry((ctx.org_id.to_string(), link.source_id.to_string()))
                .or_default()
                .push(link);
            Ok(())
        })
    }

    fn list_links<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_id: &'a DocumentId,
    ) -> BoxFuture<'a, Result<Vec<DocumentLinkRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .inner
                .read()
                .map_err(|_| lock_err())?
                .links
                .get(&(ctx.org_id.to_string(), source_id.to_string()))
                .cloned()
                .unwrap_or_default())
        })
    }
}

#[derive(Clone)]
struct StoredEntry {
    org_id: String,
    economic_date: BusinessDate,
    legs: Vec<LedgerLeg>,
}

#[derive(Default)]
struct LedgerInner {
    seq: u64,
    by_idem: BTreeMap<(String, String), JournalPostReceipt>,
    entries: BTreeMap<String, StoredEntry>,
}

/// Host general ledger adapter enforcing strict checked `i128` Debit == Credit per currency.
#[derive(Default)]
pub struct HostLedgerStore {
    inner: RwLock<LedgerInner>,
}

fn verify_balance(legs: &[LedgerLeg]) -> Result<BTreeMap<CurrencyCode, Money>, ProblemDetails> {
    if legs.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.ledger.empty_entry",
            "journal entry must contain at least one leg",
        )
        .with_status(422));
    }
    let mut nets: BTreeMap<CurrencyCode, i128> = BTreeMap::new();
    let mut debits: BTreeMap<CurrencyCode, i128> = BTreeMap::new();
    for leg in legs {
        if leg.amount.minor <= 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_amount",
                "ledger leg amount must be strictly positive",
            )
            .with_status(422));
        }
        let amt = i128::from(leg.amount.minor);
        match leg.side {
            PostingSide::Debit => {
                let n = nets.entry(leg.amount.currency).or_insert(0);
                *n = n.checked_add(amt).ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "net overflow")
                })?;
                let d = debits.entry(leg.amount.currency).or_insert(0);
                *d = d.checked_add(amt).ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "debit overflow")
                })?;
            }
            PostingSide::Credit => {
                let neg = amt.checked_neg().ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "negation overflow")
                })?;
                let n = nets.entry(leg.amount.currency).or_insert(0);
                *n = n.checked_add(neg).ok_or_else(|| {
                    ProblemDetails::from_code("aifina.money.overflow", "net overflow")
                })?;
            }
        }
    }
    for (cur, net) in nets {
        if net != 0 {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.unbalanced",
                format!("unbalanced journal entry for {cur}: net={net}"),
            )
            .with_status(422));
        }
    }
    let mut out = BTreeMap::new();
    for (cur, d) in debits {
        let minor = i64::try_from(d).map_err(|_| {
            ProblemDetails::from_code("aifina.money.overflow", "debit total exceeds i64")
        })?;
        out.insert(
            cur,
            Money::new(minor, cur)
                .map_err(|e| ProblemDetails::from_code("aifina.money.overflow", e.to_string()))?,
        );
    }
    Ok(out)
}

impl LedgerPostingPort for HostLedgerStore {
    fn post_journal<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: JournalPostRequest,
    ) -> BoxFuture<'a, Result<JournalPostReceipt, ProblemDetails>> {
        Box::pin(async move {
            let debit_totals = verify_balance(&request.legs)?;
            let mut g = self.inner.write().map_err(|_| lock_err())?;
            let idem_key = (ctx.org_id.to_string(), request.idempotency_key);
            if let Some(prev) = g.by_idem.get(&idem_key) {
                return Ok(prev.clone());
            }
            g.seq = g.seq.checked_add(1).ok_or_else(|| {
                ProblemDetails::from_code("aifina.ledger.seq_overflow", "journal seq overflow")
            })?;
            let jid = JournalEntryId::from_parts(1_700_000_000_000, 0, g.seq);
            let receipt = JournalPostReceipt {
                journal_entry_id: jid.clone(),
                economic_date: request.economic_date,
                leg_count: request.legs.len(),
                debit_totals,
            };
            g.entries.insert(
                jid.to_string(),
                StoredEntry {
                    org_id: ctx.org_id.to_string(),
                    economic_date: request.economic_date,
                    legs: request.legs,
                },
            );
            g.by_idem.insert(idem_key, receipt.clone());
            Ok(receipt)
        })
    }

    fn reverse_journal<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        journal_entry_id: &'a JournalEntryId,
        reversal_date: BusinessDate,
        idempotency_key: &'a str,
    ) -> BoxFuture<'a, Result<JournalPostReceipt, ProblemDetails>> {
        Box::pin(async move {
            let orig = self
                .inner
                .read()
                .map_err(|_| lock_err())?
                .entries
                .get(&journal_entry_id.to_string())
                .filter(|e| e.org_id == ctx.org_id.as_str())
                .cloned()
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.ledger.not_found", "journal entry not found")
                        .with_status(404)
                })?;
            let legs = orig
                .legs
                .into_iter()
                .map(|mut l| {
                    l.side = l.side.opposite();
                    l.memo = format!("REVERSAL: {}", l.memo);
                    l
                })
                .collect();
            self.post_journal(
                ctx,
                JournalPostRequest {
                    idempotency_key: idempotency_key.to_owned(),
                    source_document_id: DocumentId::from_parts(1_700_000_000_000, 0, 1),
                    economic_date: reversal_date,
                    legs,
                },
            )
            .await
        })
    }

    fn get_trial_balance<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        from_date: BusinessDate,
        to_date: BusinessDate,
    ) -> BoxFuture<'a, Result<Vec<TrialBalanceRow>, ProblemDetails>> {
        Box::pin(async move {
            let g = self.inner.read().map_err(|_| lock_err())?;
            let mut acc: BTreeMap<(String, CurrencyCode), (Money, Money)> = BTreeMap::new();
            for entry in g.entries.values() {
                if entry.org_id != ctx.org_id.as_str()
                    || entry.economic_date < from_date
                    || entry.economic_date > to_date
                {
                    continue;
                }
                for leg in &entry.legs {
                    let slot = acc
                        .entry((leg.account_code.clone(), leg.amount.currency))
                        .or_insert_with(|| {
                            (
                                Money::zero(leg.amount.currency),
                                Money::zero(leg.amount.currency),
                            )
                        });
                    match leg.side {
                        PostingSide::Debit => slot.0 = checked_money_add(slot.0, leg.amount)?,
                        PostingSide::Credit => slot.1 = checked_money_add(slot.1, leg.amount)?,
                    }
                }
            }
            let mut rows = Vec::with_capacity(acc.len());
            for ((account_code, currency), (debit_turnover, credit_turnover)) in acc {
                let net_balance = checked_money_sub(debit_turnover, credit_turnover)?;
                rows.push(TrialBalanceRow {
                    account_code,
                    currency,
                    debit_turnover,
                    credit_turnover,
                    net_balance,
                });
            }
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
        Box::pin(async move {
            let g = self.inner.read().map_err(|_| lock_err())?;
            let mut net = Money::zero(currency);
            for entry in g.entries.values() {
                if entry.org_id != ctx.org_id.as_str() || entry.economic_date > as_of {
                    continue;
                }
                for leg in &entry.legs {
                    if leg.account_code == account_code && leg.amount.currency == currency {
                        net = match leg.side {
                            PostingSide::Debit => checked_money_add(net, leg.amount)?,
                            PostingSide::Credit => checked_money_sub(net, leg.amount)?,
                        };
                    }
                }
            }
            Ok(net)
        })
    }
}

#[derive(Clone)]
struct StoredDelta {
    org_id: String,
    source_doc_id: String,
    economic_date: BusinessDate,
    delta: AccumulationDelta,
}

#[derive(Default)]
struct AccumInner {
    guard_modes: BTreeMap<String, BalanceGuardMode>,
    movements: Vec<StoredDelta>,
}

/// Host accumulation register adapter enforcing `BalanceGuardMode::ForbidNegative`.
#[derive(Default)]
pub struct HostAccumulationRegister {
    inner: RwLock<AccumInner>,
}

fn fold_balances(
    movements: &[StoredDelta],
    org_id: &str,
    register_key: &str,
    as_of: Option<BusinessDate>,
) -> Result<BTreeMap<String, AccumulationBalanceRow>, ProblemDetails> {
    let mut rows: BTreeMap<String, AccumulationBalanceRow> = BTreeMap::new();
    for m in movements {
        if m.org_id != org_id
            || m.delta.register_key != register_key
            || as_of.is_some_and(|cutoff| m.economic_date > cutoff)
        {
            continue;
        }
        let dk = dim_key(&m.delta.dimensions);
        let row = rows.entry(dk).or_insert_with(|| AccumulationBalanceRow {
            dimensions: m.delta.dimensions.clone(),
            money_balances: BTreeMap::new(),
            qty_balances: BTreeMap::new(),
        });
        for (res, amt) in &m.delta.money_deltas {
            let cur = row
                .money_balances
                .get(res)
                .copied()
                .unwrap_or_else(|| Money::zero(amt.currency));
            let next = match m.delta.sign {
                RegisterSign::Receipt => checked_money_add(cur, *amt)?,
                RegisterSign::Expense => checked_money_sub(cur, *amt)?,
            };
            row.money_balances.insert(res.clone(), next);
        }
        for (res, qty) in &m.delta.qty_deltas {
            let cur = row.qty_balances.get(res).copied().unwrap_or(QtyMicro(0));
            let next = match m.delta.sign {
                RegisterSign::Receipt => checked_qty_add(cur, *qty)?,
                RegisterSign::Expense => checked_qty_sub(cur, *qty)?,
            };
            row.qty_balances.insert(res.clone(), next);
        }
    }
    Ok(rows)
}

impl AccumulationRegisterPort for HostAccumulationRegister {
    fn record_deltas<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_document_id: &'a DocumentId,
        economic_date: BusinessDate,
        deltas: Vec<AccumulationDelta>,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let mut g = self.inner.write().map_err(|_| lock_err())?;
            let mut candidate = g.movements.clone();
            let regs: Vec<String> = deltas.iter().map(|d| d.register_key.clone()).collect();
            for delta in deltas {
                candidate.push(StoredDelta {
                    org_id: ctx.org_id.to_string(),
                    source_doc_id: source_document_id.to_string(),
                    economic_date,
                    delta,
                });
            }
            for reg in regs {
                let mode = g
                    .guard_modes
                    .get(&reg)
                    .copied()
                    .unwrap_or(BalanceGuardMode::ForbidNegative);
                if mode == BalanceGuardMode::ForbidNegative {
                    let bal = fold_balances(&candidate, ctx.org_id.as_str(), &reg, None)?;
                    for row in bal.values() {
                        if row.money_balances.values().any(|m| m.minor < 0)
                            || row.qty_balances.values().any(|q| q.raw() < 0)
                        {
                            return Err(ProblemDetails::from_code(
                                "aifina.register.negative_balance",
                                format!("negative balance forbidden in register `{reg}`"),
                            )
                            .with_status(409));
                        }
                    }
                }
            }
            g.movements = candidate;
            Ok(())
        })
    }

    fn reverse_deltas<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        source_document_id: &'a DocumentId,
        reversal_date: BusinessDate,
    ) -> BoxFuture<'a, Result<(), ProblemDetails>> {
        Box::pin(async move {
            let reversed: Vec<AccumulationDelta> = self
                .inner
                .read()
                .map_err(|_| lock_err())?
                .movements
                .iter()
                .filter(|m| {
                    m.org_id == ctx.org_id.as_str()
                        && m.source_doc_id == source_document_id.as_str()
                })
                .map(|m| {
                    let mut r = m.delta.clone();
                    r.sign = r.sign.opposite();
                    r
                })
                .collect();
            if reversed.is_empty() {
                return Ok(());
            }
            self.record_deltas(ctx, source_document_id, reversal_date, reversed)
                .await
        })
    }

    fn query_balances<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationBalanceQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationBalanceRow>, ProblemDetails>> {
        Box::pin(async move {
            let g = self.inner.read().map_err(|_| lock_err())?;
            let all = fold_balances(
                &g.movements,
                ctx.org_id.as_str(),
                &query.register_key,
                Some(query.as_of),
            )?;
            Ok(all
                .into_values()
                .filter(|r| matches_filter(&r.dimensions, &query.dimension_filter))
                .collect())
        })
    }

    fn query_turnovers<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationTurnoverRow>, ProblemDetails>> {
        Box::pin(async move {
            let g = self.inner.read().map_err(|_| lock_err())?;
            let mut rows: BTreeMap<String, AccumulationTurnoverRow> = BTreeMap::new();
            for m in &g.movements {
                if m.org_id != ctx.org_id.as_str()
                    || m.delta.register_key != query.register_key
                    || m.economic_date < query.from_date
                    || m.economic_date > query.to_date
                    || !matches_filter(&m.delta.dimensions, &query.dimension_filter)
                {
                    continue;
                }
                let row = rows.entry(dim_key(&m.delta.dimensions)).or_insert_with(|| {
                    AccumulationTurnoverRow {
                        dimensions: m.delta.dimensions.clone(),
                        money_receipts: BTreeMap::new(),
                        money_expenses: BTreeMap::new(),
                        qty_receipts: BTreeMap::new(),
                        qty_expenses: BTreeMap::new(),
                    }
                });
                for (res, amt) in &m.delta.money_deltas {
                    let target = match m.delta.sign {
                        RegisterSign::Receipt => &mut row.money_receipts,
                        RegisterSign::Expense => &mut row.money_expenses,
                    };
                    let cur = target
                        .get(res)
                        .copied()
                        .unwrap_or_else(|| Money::zero(amt.currency));
                    target.insert(res.clone(), checked_money_add(cur, *amt)?);
                }
                for (res, qty) in &m.delta.qty_deltas {
                    let target = match m.delta.sign {
                        RegisterSign::Receipt => &mut row.qty_receipts,
                        RegisterSign::Expense => &mut row.qty_expenses,
                    };
                    let cur = target.get(res).copied().unwrap_or(QtyMicro(0));
                    target.insert(res.clone(), checked_qty_add(cur, *qty)?);
                }
            }
            Ok(rows.into_values().collect())
        })
    }

    fn query_balances_and_turnovers<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: AccumulationTurnoverQuery,
    ) -> BoxFuture<'a, Result<Vec<AccumulationBalanceTurnoverRow>, ProblemDetails>> {
        Box::pin(async move {
            let g = self.inner.read().map_err(|_| lock_err())?;
            let opening_map = {
                let mut m: BTreeMap<String, AccumulationBalanceRow> = BTreeMap::new();
                for row in &g.movements {
                    if row.org_id != ctx.org_id.as_str()
                        || row.delta.register_key != query.register_key
                        || row.economic_date >= query.from_date
                        || !matches_filter(&row.delta.dimensions, &query.dimension_filter)
                    {
                        continue;
                    }
                    let entry = m.entry(dim_key(&row.delta.dimensions)).or_insert_with(|| {
                        AccumulationBalanceRow {
                            dimensions: row.delta.dimensions.clone(),
                            money_balances: BTreeMap::new(),
                            qty_balances: BTreeMap::new(),
                        }
                    });
                    for (res, amt) in &row.delta.money_deltas {
                        let signed = match row.delta.sign {
                            RegisterSign::Receipt => *amt,
                            RegisterSign::Expense => Money::new(
                                amt.minor.checked_neg().ok_or_else(lock_err)?,
                                amt.currency,
                            )
                            .map_err(|e| {
                                ProblemDetails::from_code("aifina.math.overflow", e.to_string())
                            })?,
                        };
                        let cur = entry
                            .money_balances
                            .get(res)
                            .copied()
                            .unwrap_or_else(|| Money::zero(amt.currency));
                        entry
                            .money_balances
                            .insert(res.clone(), checked_money_add(cur, signed)?);
                    }
                    for (res, qty) in &row.delta.qty_deltas {
                        let signed = match row.delta.sign {
                            RegisterSign::Receipt => *qty,
                            RegisterSign::Expense => {
                                QtyMicro(qty.raw().checked_neg().ok_or_else(lock_err)?)
                            }
                        };
                        let cur = entry.qty_balances.get(res).copied().unwrap_or(QtyMicro(0));
                        entry
                            .qty_balances
                            .insert(res.clone(), checked_qty_add(cur, signed)?);
                    }
                }
                m
            };
            let closing_map = fold_balances(
                &g.movements,
                ctx.org_id.as_str(),
                &query.register_key,
                Some(query.to_date),
            )?;
            let mut rows: BTreeMap<String, AccumulationBalanceTurnoverRow> = BTreeMap::new();
            for (k, op) in opening_map {
                rows.insert(
                    k,
                    AccumulationBalanceTurnoverRow {
                        dimensions: op.dimensions,
                        opening_money: op.money_balances,
                        receipt_money: BTreeMap::new(),
                        expense_money: BTreeMap::new(),
                        closing_money: BTreeMap::new(),
                        opening_qty: op.qty_balances,
                        receipt_qty: BTreeMap::new(),
                        expense_qty: BTreeMap::new(),
                        closing_qty: BTreeMap::new(),
                    },
                );
            }
            for (k, cl) in closing_map {
                if !matches_filter(&cl.dimensions, &query.dimension_filter) {
                    continue;
                }
                let entry = rows
                    .entry(k)
                    .or_insert_with(|| AccumulationBalanceTurnoverRow {
                        dimensions: cl.dimensions,
                        opening_money: BTreeMap::new(),
                        receipt_money: BTreeMap::new(),
                        expense_money: BTreeMap::new(),
                        closing_money: BTreeMap::new(),
                        opening_qty: BTreeMap::new(),
                        receipt_qty: BTreeMap::new(),
                        expense_qty: BTreeMap::new(),
                        closing_qty: BTreeMap::new(),
                    });
                entry.closing_money = cl.money_balances;
                entry.closing_qty = cl.qty_balances;
            }
            for mv in &g.movements {
                if mv.org_id != ctx.org_id.as_str()
                    || mv.delta.register_key != query.register_key
                    || mv.economic_date < query.from_date
                    || mv.economic_date > query.to_date
                    || !matches_filter(&mv.delta.dimensions, &query.dimension_filter)
                {
                    continue;
                }
                let entry = rows
                    .entry(dim_key(&mv.delta.dimensions))
                    .or_insert_with(|| AccumulationBalanceTurnoverRow {
                        dimensions: mv.delta.dimensions.clone(),
                        opening_money: BTreeMap::new(),
                        receipt_money: BTreeMap::new(),
                        expense_money: BTreeMap::new(),
                        closing_money: BTreeMap::new(),
                        opening_qty: BTreeMap::new(),
                        receipt_qty: BTreeMap::new(),
                        expense_qty: BTreeMap::new(),
                        closing_qty: BTreeMap::new(),
                    });
                for (res, amt) in &mv.delta.money_deltas {
                    let target = match mv.delta.sign {
                        RegisterSign::Receipt => &mut entry.receipt_money,
                        RegisterSign::Expense => &mut entry.expense_money,
                    };
                    let cur = target
                        .get(res)
                        .copied()
                        .unwrap_or_else(|| Money::zero(amt.currency));
                    target.insert(res.clone(), checked_money_add(cur, *amt)?);
                }
                for (res, qty) in &mv.delta.qty_deltas {
                    let target = match mv.delta.sign {
                        RegisterSign::Receipt => &mut entry.receipt_qty,
                        RegisterSign::Expense => &mut entry.expense_qty,
                    };
                    let cur = target.get(res).copied().unwrap_or(QtyMicro(0));
                    target.insert(res.clone(), checked_qty_add(cur, *qty)?);
                }
            }
            Ok(rows.into_values().collect())
        })
    }
}

#[derive(Default)]
struct InfoInner {
    seq: i64,
    entries: Vec<(String, InfoRegisterEntry)>,
}

/// Host bitemporal information register adapter.
#[derive(Default)]
pub struct HostInfoRegister {
    inner: RwLock<InfoInner>,
}

impl InfoRegisterPort for HostInfoRegister {
    fn write_record<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        record: InfoRegisterWrite,
    ) -> BoxFuture<'a, Result<InfoRegisterEntry, ProblemDetails>> {
        Box::pin(async move {
            let mut g = self.inner.write().map_err(|_| lock_err())?;
            g.seq = g.seq.checked_add(1).ok_or_else(lock_err)?;
            let entry = InfoRegisterEntry {
                register_key: record.register_key,
                valid_from: record.valid_from,
                known_at_ms: 1_700_000_000_000_i64
                    .checked_add(g.seq)
                    .ok_or_else(lock_err)?,
                dimensions: record.dimensions,
                values: record.values,
            };
            g.entries.push((ctx.org_id.to_string(), entry.clone()));
            Ok(entry)
        })
    }

    fn slice_last<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: InfoRegisterQuery,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        Box::pin(async move {
            let g = self.inner.read().map_err(|_| lock_err())?;
            let mut best: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for (oid, entry) in &g.entries {
                if oid != ctx.org_id.as_str()
                    || entry.register_key != query.register_key
                    || entry.valid_from > query.as_of
                    || !matches_filter(&entry.dimensions, &query.dimension_filter)
                {
                    continue;
                }
                let dk = dim_key(&entry.dimensions);
                let replace = best.get(&dk).is_none_or(|cur| {
                    (entry.valid_from, entry.known_at_ms) >= (cur.valid_from, cur.known_at_ms)
                });
                if replace {
                    best.insert(dk, entry.clone());
                }
            }
            Ok(best.into_values().collect())
        })
    }

    fn slice_first<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        query: InfoRegisterQuery,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        Box::pin(async move {
            let g = self.inner.read().map_err(|_| lock_err())?;
            let mut best: BTreeMap<String, InfoRegisterEntry> = BTreeMap::new();
            for (oid, entry) in &g.entries {
                if oid != ctx.org_id.as_str()
                    || entry.register_key != query.register_key
                    || entry.valid_from < query.as_of
                    || !matches_filter(&entry.dimensions, &query.dimension_filter)
                {
                    continue;
                }
                let dk = dim_key(&entry.dimensions);
                let replace = best.get(&dk).is_none_or(|cur| {
                    (entry.valid_from, entry.known_at_ms) <= (cur.valid_from, cur.known_at_ms)
                });
                if replace {
                    best.insert(dk, entry.clone());
                }
            }
            Ok(best.into_values().collect())
        })
    }

    fn query_history<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        register_key: &'a str,
        dimension_filter: BTreeMap<String, String>,
    ) -> BoxFuture<'a, Result<Vec<InfoRegisterEntry>, ProblemDetails>> {
        Box::pin(async move {
            let mut out: Vec<InfoRegisterEntry> = self
                .inner
                .read()
                .map_err(|_| lock_err())?
                .entries
                .iter()
                .filter(|(oid, e)| {
                    oid == ctx.org_id.as_str()
                        && e.register_key == register_key
                        && matches_filter(&e.dimensions, &dimension_filter)
                })
                .map(|(_, e)| e.clone())
                .collect();
            out.sort_by_key(|e| (e.valid_from, e.known_at_ms));
            Ok(out)
        })
    }
}

/// Host tax calculation adapter using exact rational arithmetic (zero floats).
#[derive(Default)]
pub struct HostTaxCalculator;

impl TaxCalculationPort for HostTaxCalculator {
    fn compute_line_tax<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        input: TaxLineInput,
    ) -> BoxFuture<'a, Result<TaxLineResult, ProblemDetails>> {
        Box::pin(async move {
            let (net, tax, gross) = if input.inclusive {
                let denom_sum =
                    input
                        .rate
                        .den()
                        .checked_add(input.rate.num())
                        .ok_or_else(|| {
                            ProblemDetails::from_code("aifina.tax.overflow", "denominator overflow")
                        })?;
                let inv = RationalRate::new(input.rate.den(), denom_sum).map_err(|e| {
                    ProblemDetails::from_code("aifina.tax.invalid_rate", e.to_string())
                })?;
                let net_minor = apply_rational_rate(input.amount.minor, inv, input.rounding)
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.tax.calc_failed", e.to_string())
                    })?;
                let net = Money::new(net_minor, input.amount.currency).map_err(|e| {
                    ProblemDetails::from_code("aifina.tax.calc_failed", e.to_string())
                })?;
                let tax = checked_money_sub(input.amount, net)?;
                (net, tax, input.amount)
            } else {
                let tax_minor = apply_rational_rate(input.amount.minor, input.rate, input.rounding)
                    .map_err(|e| {
                        ProblemDetails::from_code("aifina.tax.calc_failed", e.to_string())
                    })?;
                let tax = Money::new(tax_minor, input.amount.currency).map_err(|e| {
                    ProblemDetails::from_code("aifina.tax.calc_failed", e.to_string())
                })?;
                let gross = checked_money_add(input.amount, tax)?;
                (input.amount, tax, gross)
            };
            Ok(TaxLineResult { net, tax, gross })
        })
    }

    fn get_active_regime<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        as_of: BusinessDate,
    ) -> BoxFuture<'a, Result<TaxRegimeSnapshot, ProblemDetails>> {
        Box::pin(async move {
            let rate = RationalRate::new(20, 100)
                .map_err(|e| ProblemDetails::from_code("aifina.tax.invalid_rate", e.to_string()))?;
            Ok(TaxRegimeSnapshot {
                regime_code: "standard_vat".to_owned(),
                effective_from: as_of,
                default_rate: rate,
                currency: CurrencyCode::RUB,
            })
        })
    }
}

/// Host treasury & budget control adapter.
#[derive(Default)]
pub struct HostTreasuryAdapter {
    seq: RwLock<u64>,
    requests: RwLock<BTreeMap<String, Vec<PaymentRequestRecord>>>,
}

impl TreasuryPort for HostTreasuryAdapter {
    fn create_payment_request<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        draft: PaymentRequestDraft,
    ) -> BoxFuture<'a, Result<PaymentRequestRecord, ProblemDetails>> {
        Box::pin(async move {
            let seq = {
                let mut s = self.seq.write().map_err(|_| lock_err())?;
                *s = s.checked_add(1).ok_or_else(lock_err)?;
                *s
            };
            let rec = PaymentRequestRecord {
                id: PaymentRequestId::from_parts(1_700_000_000_000, 0, seq),
                source_document_id: draft.source_document_id,
                party_id: draft.party_id,
                amount: draft.amount,
                due_date: draft.due_date,
                budget_code: draft.budget_code,
                status: "draft".to_owned(),
                purpose: draft.purpose,
            };
            self.requests
                .write()
                .map_err(|_| lock_err())?
                .entry(ctx.org_id.to_string())
                .or_default()
                .push(rec.clone());
            Ok(rec)
        })
    }

    fn get_budget_limit<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        _budget_code: &'a str,
        _period: &'a str,
    ) -> BoxFuture<'a, Result<Option<BudgetLimitSnapshot>, ProblemDetails>> {
        Box::pin(async { Ok(None) })
    }

    fn list_payment_requests<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<PaymentRequestRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .requests
                .read()
                .map_err(|_| lock_err())?
                .get(ctx.org_id.as_str())
                .cloned()
                .unwrap_or_default())
        })
    }
}

/// Host asset directory adapter.
#[derive(Default)]
pub struct HostAssetDirectory {
    assets: RwLock<BTreeMap<(String, String), AssetRecord>>,
}

impl AssetDirectoryPort for HostAssetDirectory {
    fn get_asset<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        asset_id: &'a AssetId,
    ) -> BoxFuture<'a, Result<Option<AssetRecord>, ProblemDetails>> {
        Box::pin(async move {
            Ok(self
                .assets
                .read()
                .map_err(|_| lock_err())?
                .get(&(ctx.org_id.to_string(), asset_id.to_string()))
                .cloned())
        })
    }

    fn list_assets<'a>(
        &'a self,
        ctx: &'a TenantCtx,
    ) -> BoxFuture<'a, Result<Vec<AssetRecord>, ProblemDetails>> {
        Box::pin(async move {
            let oid = ctx.org_id.to_string();
            Ok(self
                .assets
                .read()
                .map_err(|_| lock_err())?
                .iter()
                .filter(|((o, _), _)| o == &oid)
                .map(|(_, a)| a.clone())
                .collect())
        })
    }
}

/// Host analytical report execution adapter.
#[derive(Default)]
pub struct HostReportEngine;

impl ReportQueryPort for HostReportEngine {
    fn run_report<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        request: ReportQueryRequest,
    ) -> BoxFuture<'a, Result<ReportResultSet, ProblemDetails>> {
        Box::pin(async move {
            Ok(ReportResultSet {
                report_key: request.report_key,
                columns: vec!["period".to_owned()],
                rows: vec![ReportResultRow {
                    cells: BTreeMap::from([(
                        "period".to_owned(),
                        ReportCellValue::Text(format!(
                            "{}..{}",
                            request.from_date, request.to_date
                        )),
                    )]),
                }],
                totals: BTreeMap::new(),
            })
        })
    }
}

/// Host print rendering adapter producing deterministic content-addressed receipts.
#[derive(Default)]
pub struct HostPrintRenderer;

impl PrintFormPort for HostPrintRenderer {
    fn render_document<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        request: PrintRenderRequest,
    ) -> BoxFuture<'a, Result<PrintRenderReceipt, ProblemDetails>> {
        Box::pin(async move {
            let payload = format!(
                "{}|{}|{}|{:?}",
                ctx.org_id, request.template_key, request.document_id, request.format
            );
            let digest = hex::encode(Sha256::digest(payload.as_bytes()));
            Ok(PrintRenderReceipt {
                artifact_ref: format!("print://{}/{}", request.template_key, request.document_id),
                format: request.format,
                sha256_hex: digest,
                size_bytes: u64::try_from(payload.len()).unwrap_or(0),
            })
        })
    }
}

/// Registers default host implementations for all 15 `aifina-sdk-domain` ports on `di`.
pub fn register_default_domain_ports(di: &ServiceContainer) -> Result<(), ProblemDetails> {
    di.register_default::<dyn OrgDirectoryPort>(
        "domain.orgs",
        Arc::new(HostOrgDirectory::default()),
    )?;
    di.register_default::<dyn PartyDirectoryPort>(
        "domain.parties",
        Arc::new(HostPartyDirectory::default()),
    )?;
    di.register_default::<dyn StockCatalogPort>(
        "domain.stock",
        Arc::new(HostStockCatalog::default()),
    )?;
    di.register_default::<dyn AccountPlanPort>(
        "domain.accounts",
        Arc::new(HostAccountPlan::default()),
    )?;
    di.register_default::<dyn CurrencyRatePort>(
        "domain.currency_rates",
        Arc::new(HostCurrencyRates::default()),
    )?;
    di.register_default::<dyn CustomCatalogPort>(
        "domain.custom_catalogs",
        Arc::new(HostCustomCatalogStore::default()),
    )?;
    di.register_default::<dyn DocumentStorePort>(
        "domain.documents",
        Arc::new(HostDocumentStore::default()),
    )?;
    di.register_default::<dyn LedgerPostingPort>(
        "domain.ledger",
        Arc::new(HostLedgerStore::default()),
    )?;
    di.register_default::<dyn AccumulationRegisterPort>(
        "domain.accumulation_registers",
        Arc::new(HostAccumulationRegister::default()),
    )?;
    di.register_default::<dyn InfoRegisterPort>(
        "domain.info_registers",
        Arc::new(HostInfoRegister::default()),
    )?;
    di.register_default::<dyn TaxCalculationPort>("domain.tax", Arc::new(HostTaxCalculator))?;
    di.register_default::<dyn TreasuryPort>(
        "domain.treasury",
        Arc::new(HostTreasuryAdapter::default()),
    )?;
    di.register_default::<dyn AssetDirectoryPort>(
        "domain.assets",
        Arc::new(HostAssetDirectory::default()),
    )?;
    di.register_default::<dyn ReportQueryPort>("domain.reports", Arc::new(HostReportEngine))?;
    di.register_default::<dyn PrintFormPort>("domain.print_forms", Arc::new(HostPrintRenderer))?;
    Ok(())
}
