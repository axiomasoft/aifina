//! Native Rust Local API (`LocalHeadlessEngine`) and polyglot UniFFI facade (`EngineHandle`).

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use aifina_core::{
    BusinessDate, CurrencyCode as CoreCurrency, JournalEntryId, OrgId, PartyId,
    PrefixedUlid as CoreUlid, ProblemDetails, TaxId, UnitOfWork, WireMoney, apply_rational_rate,
};
use aifina_ledger::domain::{
    coa::{AccountVersion, BookScope},
    journal::{JournalBuilder, PostingGroup},
};
use aifina_org::tenancy_hierarchy::CoreOrganization;
use aifina_parties::domain::Party;
use aifina_stock::{LockedItem, Method, Pool, PostingPlan, Receipt};
use aifina_tax::domain::quote::{Basis, Quote, Rule, quote_lines};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::Mutex;

use crate::{
    ActorScope, AifinaFfiError, CurrencyCode, EngineConfig, EntrySideWire, JournalLegWire,
    MoneyWire, PostedJournalWire, PrefixedUlid, RationalRateWire, RoundingModeWire, err422,
    problem,
};

struct NoInterrupt;
impl cel::Interrupt for NoInterrupt {
    fn is_interrupted(&self) -> bool {
        false
    }
}

/// Shared unit-of-work boundary for [`LocalHeadlessEngine`] across all 6 core crates.
#[derive(Debug)]
pub struct LocalUnitOfWork {
    /// Reserved `JournalEntryId`.
    pub journal_id: JournalEntryId,
    commits: Arc<AtomicU64>,
    rollbacks: Arc<AtomicU64>,
    finalized: bool,
}

impl UnitOfWork for LocalUnitOfWork {
    fn commit(mut self) -> Result<(), ProblemDetails> {
        if self.finalized {
            return Err(
                ProblemDetails::from_code("aifina.oem.transaction_closed", "closed")
                    .with_status(409),
            );
        }
        self.finalized = true;
        self.commits.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn rollback(mut self) -> Result<(), ProblemDetails> {
        if !self.finalized {
            self.finalized = true;
            self.rollbacks.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    }
}

impl Drop for LocalUnitOfWork {
    fn drop(&mut self) {
        if !self.finalized {
            self.finalized = true;
            self.rollbacks.fetch_add(1, Ordering::SeqCst);
        }
    }
}

/// Complete domain input for one atomic cross-crate Local API operation.
pub struct LocalOperationInput {
    /// Owning organization (`aifina-org`).
    pub org: CoreOrganization,
    /// Business partner (`aifina-parties`).
    pub party: Party,
    /// Locked inventory snapshot (`aifina-stock`).
    pub locked_item: LockedItem,
    /// Stock cost pool (`aifina-stock`).
    pub stock_pool: Pool,
    /// Valuation method (`aifina-stock`).
    pub stock_method: Method,
    /// Inbound receipt (`aifina-stock`).
    pub stock_receipt: Receipt,
    /// Tax quote basis (`aifina-tax`).
    pub tax_basis: Basis,
    /// Business date (`aifina-tax`).
    pub tax_date: BusinessDate,
    /// Effective tax rules (`aifina-tax`).
    pub tax_rules: BTreeMap<TaxId, Rule>,
    /// Multi-book posting group (`aifina-ledger`).
    pub posting_group: PostingGroup,
    /// Account versions (`aifina-ledger`).
    pub accounts: BTreeMap<CoreUlid, AccountVersion>,
    /// Snapshot instant in Unix ms.
    pub known_at_ms: i64,
}

/// Validated outputs from [`LocalHeadlessEngine::execute_in_uow`].
#[derive(Debug)]
pub struct LocalOperationResult {
    /// Organization ID.
    pub org_id: OrgId,
    /// Partner ID.
    pub party_id: PartyId,
    /// Stock plan.
    pub stock_plan: PostingPlan,
    /// Tax quote.
    pub tax_quote: Quote,
    /// Pre-tax profit impact per book.
    pub book_profits: BTreeMap<BookScope, i128>,
    /// Monotonic journal entry ID.
    pub journal_id: JournalEntryId,
}

/// Native Rust Level 3 Headless OEM engine composing all 6 domain crates (`0` HTTP/UI/SQL).
#[derive(Debug, Default)]
pub struct LocalHeadlessEngine {
    commits: Arc<AtomicU64>,
    rollbacks: Arc<AtomicU64>,
}

impl LocalHeadlessEngine {
    /// Returns `(committed, rolled_back)` unit-of-work counters.
    pub fn counts(&self) -> (u64, u64) {
        (
            self.commits.load(Ordering::SeqCst),
            self.rollbacks.load(Ordering::SeqCst),
        )
    }
    /// Executes org, party, stock, tax, and balanced ledger checks in one `UnitOfWork`.
    pub fn execute_in_uow(
        &self,
        i: LocalOperationInput,
    ) -> Result<(LocalOperationResult, LocalUnitOfWork), ProblemDetails> {
        i.org.validate().map_err(|e| {
            ProblemDetails::from_code("aifina.org.invalid_organization", e.to_string())
                .with_status(422)
        })?;
        i.party.validate()?;
        let stock_plan = i
            .locked_item
            .receive(&i.stock_pool, i.stock_method, i.stock_receipt)
            .map_err(|e| {
                ProblemDetails::from_code("aifina.inventory.invalid_receipt", e.to_string())
                    .with_status(e.status())
            })?;
        let amt = i.tax_basis.amount;
        let tax_quote = quote_lines(
            i.tax_basis,
            i.tax_date,
            &i.tax_rules,
            &[(amt, BTreeMap::new())],
            || NoInterrupt,
        )?;
        let book_profits =
            JournalBuilder::build(&i.posting_group, &i.accounts, i.known_at_ms, None)?;
        let journal_id = JournalEntryId::generate();
        let uow = LocalUnitOfWork {
            journal_id: journal_id.clone(),
            commits: Arc::clone(&self.commits),
            rollbacks: Arc::clone(&self.rollbacks),
            finalized: false,
        };
        let res = LocalOperationResult {
            org_id: i.org.id,
            party_id: i.party.id,
            stock_plan,
            tax_quote,
            book_profits,
            journal_id,
        };
        Ok((res, uow))
    }
}

async fn run_on<T: Send + 'static>(
    rt: &Runtime,
    fut: impl Future<Output = Result<T, AifinaFfiError>> + Send + 'static,
) -> Result<T, AifinaFfiError> {
    rt.spawn(fut).await.map_err(|e| AifinaFfiError::Runtime {
        message: e.to_string(),
    })?
}

/// Polyglot UniFFI handle owning a dedicated multi-thread Tokio runtime (`0` `uniffi/tokio`).
#[derive(uniffi::Object)]
pub struct EngineHandle {
    runtime: Arc<Runtime>,
    uow_ttl: Duration,
    database_url: String,
    rollbacks: Arc<AtomicU64>,
}

impl EngineHandle {
    fn build(cfg: EngineConfig, uow_ttl: Duration) -> Result<Arc<Self>, AifinaFfiError> {
        if cfg.database_url.trim().is_empty() {
            return Err(problem(
                400,
                "aifina.oem.empty_dsn",
                "empty DSN",
                "Pass ':memory:' or a valid URI.",
            ));
        }
        let workers = cfg.worker_threads.clamp(1, 32) as usize;
        let rt = Builder::new_multi_thread()
            .worker_threads(workers)
            .thread_name("aifina-oem-rt")
            .enable_all()
            .build()
            .map_err(|e| AifinaFfiError::Runtime {
                message: e.to_string(),
            })?;
        Ok(Arc::new(Self {
            runtime: Arc::new(rt),
            uow_ttl,
            database_url: cfg.database_url,
            rollbacks: Arc::new(AtomicU64::new(0)),
        }))
    }
    #[cfg(test)]
    pub(crate) fn open_with_ttl_ms(
        cfg: EngineConfig,
        ms: u64,
    ) -> Result<Arc<Self>, AifinaFfiError> {
        Self::build(cfg, Duration::from_millis(ms.max(1)))
    }
}

#[uniffi::export]
impl EngineHandle {
    /// Synchronously opens the OEM engine and starts its multi-thread Tokio runtime.
    #[uniffi::constructor]
    pub fn open(config: EngineConfig) -> Result<Arc<Self>, AifinaFfiError> {
        let secs = if config.uow_ttl_seconds == 0 {
            30
        } else {
            config.uow_ttl_seconds.clamp(1, 300)
        };
        Self::build(config, Duration::from_secs(u64::from(secs)))
    }

    /// Opens a unit of work guarded by a TTL watchdog and `Drop` rollback.
    pub async fn begin_unit_of_work(
        &self,
        scope: ActorScope,
    ) -> Result<Arc<UnitOfWorkHandle>, AifinaFfiError> {
        let (rt_in, ttl, db, rc) = (
            Arc::clone(&self.runtime),
            self.uow_ttl,
            self.database_url.clone(),
            Arc::clone(&self.rollbacks),
        );
        run_on(&self.runtime, async move {
            let tx = ActiveTx {
                _scope: scope,
                legs: Vec::new(),
                _db: db,
                rollbacks: rc,
            };
            let state = Arc::new(Mutex::new(Some(tx)));
            let wd = Arc::clone(&state);
            let watchdog = tokio::spawn(async move {
                tokio::time::sleep(ttl).await;
                rollback_locked(&wd).await;
            });
            Ok(Arc::new(UnitOfWorkHandle {
                runtime: rt_in,
                state,
                watchdog,
            }))
        })
        .await
    }

    /// Total unit-of-work rollbacks (explicit, TTL watchdog, or `Drop`).
    pub fn rollback_count(&self) -> u64 {
        self.rollbacks.load(Ordering::SeqCst)
    }
}

struct ActiveTx {
    _scope: ActorScope,
    legs: Vec<(JournalLegWire, WireMoney)>,
    _db: String,
    rollbacks: Arc<AtomicU64>,
}

impl ActiveTx {
    fn rollback_sync(self) {
        self.rollbacks.fetch_add(1, Ordering::SeqCst);
        drop(self.legs);
    }
}

async fn rollback_locked(state: &Mutex<Option<ActiveTx>>) {
    if let Some(tx) = state.lock().await.take() {
        tx.rollback_sync();
    }
}

/// Active OEM unit-of-work handle with TTL watchdog and `Drop` rollback.
#[derive(uniffi::Object)]
pub struct UnitOfWorkHandle {
    runtime: Arc<Runtime>,
    state: Arc<Mutex<Option<ActiveTx>>>,
    watchdog: tokio::task::JoinHandle<()>,
}

impl Drop for UnitOfWorkHandle {
    fn drop(&mut self) {
        self.watchdog.abort();
        if let Ok(mut g) = self.state.try_lock() {
            if let Some(tx) = g.take() {
                tx.rollback_sync();
            }
        } else {
            let state = Arc::clone(&self.state);
            self.runtime
                .spawn(async move { rollback_locked(&state).await });
        }
    }
}

fn check_balance(tx: &ActiveTx, idem: &str) -> Result<(CoreCurrency, i128), AifinaFfiError> {
    if idem.trim().is_empty() {
        return Err(problem(
            400,
            "aifina.validation.missing_idempotency_key",
            "empty key",
            "Pass unique key.",
        ));
    }
    if tx.legs.len() < 2 {
        return Err(err422("aifina.ledger.insufficient_legs", "need >= 2 legs"));
    }
    let (mut dr, mut cr) = (
        BTreeMap::<CoreCurrency, i128>::new(),
        BTreeMap::<CoreCurrency, i128>::new(),
    );
    for (leg, p) in &tx.legs {
        let map = match leg.side {
            EntrySideWire::Debit => &mut dr,
            EntrySideWire::Credit => &mut cr,
        };
        let acc = map.entry(p.currency).or_insert(0);
        *acc = acc
            .checked_add(i128::from(p.minor))
            .ok_or_else(|| AifinaFfiError::Runtime {
                message: "overflow".into(),
            })?;
    }
    if dr != cr {
        return Err(err422(
            "aifina.ledger.unbalanced_journal",
            "debit != credit",
        ));
    }
    dr.into_iter()
        .next()
        .ok_or(AifinaFfiError::TransactionClosed)
}

#[uniffi::export]
impl UnitOfWorkHandle {
    /// Stages validated positive journal legs.
    pub async fn stage_journal_legs(
        &self,
        legs: Vec<JournalLegWire>,
    ) -> Result<(), AifinaFfiError> {
        let state = Arc::clone(&self.state);
        run_on(&self.runtime, async move {
            let mut guard = state.lock().await;
            let tx = guard.as_mut().ok_or(AifinaFfiError::TransactionClosed)?;
            let mut ok = Vec::with_capacity(legs.len());
            for leg in legs {
                if leg.account_code.trim().is_empty() {
                    return Err(err422("aifina.ledger.empty_account_code", "empty account"));
                }
                let parsed = leg.amount.parse_positive()?;
                ok.push((leg, parsed));
            }
            tx.legs.extend(ok);
            Ok(())
        })
        .await
    }

    /// Computes exact tax via `RationalRate` and explicit `RoundingModeWire`.
    pub async fn quote_tax_amount(
        &self,
        base: MoneyWire,
        rate: RationalRateWire,
        rounding: RoundingModeWire,
    ) -> Result<MoneyWire, AifinaFfiError> {
        let state = Arc::clone(&self.state);
        run_on(&self.runtime, async move {
            if state.lock().await.is_none() {
                return Err(AifinaFfiError::TransactionClosed);
            }
            let (b, r) = (base.parse_positive()?, rate.to_core()?);
            let minor = apply_rational_rate(b.minor, r, rounding.into_core())
                .map_err(|e| err422("aifina.tax.calculation_overflow", e.to_string()))?;
            Ok(MoneyWire::from_wire_money(WireMoney::new(
                minor, b.currency,
            )))
        })
        .await
    }

    /// Verifies double-entry balance and commits, returning a monotonic `JournalEntryId`.
    pub async fn commit(
        &self,
        idempotency_key: String,
    ) -> Result<PostedJournalWire, AifinaFfiError> {
        let state = Arc::clone(&self.state);
        let posted = run_on(&self.runtime, async move {
            let mut guard = state.lock().await;
            let tx = guard.as_ref().ok_or(AifinaFfiError::TransactionClosed)?;
            let (ccy, sum) = check_balance(tx, &idempotency_key)?;
            let _closed = guard.take();
            Ok(PostedJournalWire {
                journal_id: PrefixedUlid::from_core(
                    JournalEntryId::generate().as_prefixed().clone(),
                ),
                debit_total: MoneyWire {
                    minor: sum.to_string(),
                    currency: CurrencyCode::from_core(ccy),
                },
            })
        })
        .await?;
        self.watchdog.abort();
        Ok(posted)
    }

    /// Explicitly rolls back staged changes and closes the unit of work.
    pub async fn rollback(&self) -> Result<(), AifinaFfiError> {
        self.watchdog.abort();
        let state = Arc::clone(&self.state);
        run_on(&self.runtime, async move {
            rollback_locked(&state).await;
            Ok(())
        })
        .await
    }
}
