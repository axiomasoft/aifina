//! Persistent SQLite 3.54 `STRICT` implementation of all `aifina-sdk-domain` ports.

#![deny(unsafe_code)]

pub mod accounting;
pub mod catalogs;
pub mod ddl;
pub mod documents;
pub mod operations;
pub mod tx_manager;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use aifina_ports::FileCustodyPort;
use aifina_sdk_domain::{
    AccountPlanPort, AccumulationRegisterPort, AssetDirectoryPort, CalculationRegisterPort,
    CurrencyRatePort, CustomCatalogPort, DocumentDerivationPort, DocumentStorePort,
    DomainTxManagerPort, HitlApprovalPort, InfoRegisterPort, LedgerPostingPort,
    OpeningBalanceLoaderPort, OrgDirectoryPort, OutboxPublisherPort, PartyDirectoryPort,
    PrintFormPort, ReportQueryPort, SettingsStorePort, StockCatalogPort, TaxCalculationPort,
    TreasuryPort,
};
use aifina_sdk_metadata::BalanceGuardMode;
use erp_sdk_core::{Money, ProblemDetails, QtyMicro};
use erp_sdk_runtime::ServiceContainer;
use rusqlite::{Connection, OptionalExtension, params};

pub use ddl::{SDK_RUNTIME_STRICT_DDL, apply_sdk_runtime_ddl};

/// Thread-safe persistent SQLite 3.54 `STRICT` backend for the entire `aifina-sdk` domain layer.
pub struct SqliteSdkStore {
    pub(crate) conn: Arc<Mutex<Connection>>,
    pub(crate) custody: Arc<dyn FileCustodyPort>,
    pub(crate) drilldown_key: [u8; 32],
}

impl SqliteSdkStore {
    /// Opens a fresh in-memory SQLite store with `STRICT` SDK tables applied.
    pub fn open_in_memory(custody: Arc<dyn FileCustodyPort>) -> Result<Self, ProblemDetails> {
        let conn = Connection::open_in_memory().map_err(sql_err)?;
        configure_conn(&conn, false)?;
        apply_sdk_runtime_ddl(&conn).map_err(sql_err)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            custody,
            drilldown_key: default_drilldown_key(),
        })
    }

    /// Opens or creates an on-disk SQLite store (`WAL`, `synchronous = FULL`) with `STRICT` DDL.
    pub fn open_file(
        path: &Path,
        custody: Arc<dyn FileCustodyPort>,
    ) -> Result<Self, ProblemDetails> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.infra.sqlite_io",
                    format!("failed to create sqlite parent dir: {e}"),
                )
                .with_status(500)
            })?;
        }
        let conn = Connection::open(path).map_err(sql_err)?;
        configure_conn(&conn, true)?;
        apply_sdk_runtime_ddl(&conn).map_err(sql_err)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            custody,
            drilldown_key: default_drilldown_key(),
        })
    }

    /// Overrides the 32-byte HMAC-SHA256 key used when signing account-card drilldown URIs.
    #[must_use]
    pub const fn with_drilldown_key(mut self, key: [u8; 32]) -> Self {
        self.drilldown_key = key;
        self
    }

    /// Returns the configured HMAC-SHA256 drilldown signing key.
    #[must_use]
    pub const fn drilldown_key(&self) -> &[u8; 32] {
        &self.drilldown_key
    }

    /// Returns the shared [`FileCustodyPort`] used by [`PrintFormPort`].
    #[must_use]
    pub fn custody(&self) -> &Arc<dyn FileCustodyPort> {
        &self.custody
    }

    /// Configures the negative-balance guard mode for an accumulation register.
    pub fn set_balance_guard(
        &self,
        register_key: &str,
        mode: BalanceGuardMode,
    ) -> Result<(), ProblemDetails> {
        let mode_str = match mode {
            BalanceGuardMode::ForbidNegative => "forbid_negative",
            BalanceGuardMode::AllowNegative => "allow_negative",
        };
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO sdk_accum_guards (register_key, guard_mode) VALUES (?1, ?2)
             ON CONFLICT(register_key) DO UPDATE SET guard_mode = excluded.guard_mode",
            params![register_key, mode_str],
        )
        .map_err(sql_err)?;
        Ok(())
    }

    /// Returns all outbox events durably recorded inside `org_id`.
    pub fn list_outbox_events(
        &self,
        org_id: &str,
    ) -> Result<Vec<erp_sdk_core::EventEnvelope>, ProblemDetails> {
        let conn = self.lock_conn()?;
        let mut stmt = conn
            .prepare(
                "SELECT envelope_json FROM sdk_outbox_events WHERE org_id = ?1 ORDER BY id ASC",
            )
            .map_err(sql_err)?;
        let rows = stmt
            .query_map(params![org_id], |r| r.get::<_, String>(0))
            .map_err(sql_err)?;
        let mut out = Vec::new();
        for row in rows {
            let raw = row.map_err(sql_err)?;
            out.push(serde_json::from_str(&raw).map_err(json_err)?);
        }
        Ok(out)
    }

    /// Registers all 20 `aifina-sdk-domain` ports plus `OpeningBalanceLoaderPort` and
    /// `HitlApprovalPort` into `di`.
    pub fn register_all_ports(self: &Arc<Self>, di: &ServiceContainer) -> Result<(), ProblemDetails> {
        di.register_default::<dyn OrgDirectoryPort>("domain.orgs", Arc::clone(self) as _)?;
        di.register_default::<dyn PartyDirectoryPort>("domain.parties", Arc::clone(self) as _)?;
        di.register_default::<dyn StockCatalogPort>("domain.stock", Arc::clone(self) as _)?;
        di.register_default::<dyn AccountPlanPort>("domain.accounts", Arc::clone(self) as _)?;
        di.register_default::<dyn CurrencyRatePort>(
            "domain.currency_rates",
            Arc::clone(self) as _,
        )?;
        di.register_default::<dyn CustomCatalogPort>(
            "domain.custom_catalogs",
            Arc::clone(self) as _,
        )?;
        di.register_default::<dyn DocumentStorePort>("domain.documents", Arc::clone(self) as _)?;
        di.register_default::<dyn LedgerPostingPort>("domain.ledger", Arc::clone(self) as _)?;
        di.register_default::<dyn AccumulationRegisterPort>(
            "domain.accumulation_registers",
            Arc::clone(self) as _,
        )?;
        di.register_default::<dyn InfoRegisterPort>(
            "domain.info_registers",
            Arc::clone(self) as _,
        )?;
        di.register_default::<dyn TaxCalculationPort>("domain.tax", Arc::clone(self) as _)?;
        di.register_default::<dyn TreasuryPort>("domain.treasury", Arc::clone(self) as _)?;
        di.register_default::<dyn AssetDirectoryPort>("domain.assets", Arc::clone(self) as _)?;
        di.register_default::<dyn ReportQueryPort>("domain.reports", Arc::clone(self) as _)?;
        di.register_default::<dyn PrintFormPort>("domain.print_forms", Arc::clone(self) as _)?;
        di.register_default::<dyn CalculationRegisterPort>(
            "domain.calculation_registers",
            Arc::clone(self) as _,
        )?;
        di.register_default::<dyn SettingsStorePort>("domain.settings", Arc::clone(self) as _)?;
        di.register_default::<dyn DocumentDerivationPort>(
            "domain.derivations",
            Arc::clone(self) as _,
        )?;
        di.register_default::<dyn OutboxPublisherPort>("domain.outbox", Arc::clone(self) as _)?;
        di.register_default::<dyn DomainTxManagerPort>("domain.tx_manager", Arc::clone(self) as _)?;
        di.register_default::<dyn OpeningBalanceLoaderPort>(
            "eco.opening_balance_loader",
            Arc::clone(self) as _,
        )?;
        di.register_default::<dyn HitlApprovalPort>("eco.hitl_approval", Arc::clone(self) as _)?;
        Ok(())
    }

    pub(crate) fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, ProblemDetails> {
        self.conn.lock().map_err(|_| {
            ProblemDetails::from_code("aifina.infra.lock_poisoned", "sqlite sdk lock poisoned")
                .with_status(500)
        })
    }
}

fn default_drilldown_key() -> [u8; 32] {
    let mut key = [0u8; 32];
    let _ = getrandom::fill(&mut key);
    key
}

fn configure_conn(conn: &Connection, file_backed: bool) -> Result<(), ProblemDetails> {
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 5000;")
        .map_err(sql_err)?;
    if file_backed {
        conn.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = FULL;")
            .map_err(sql_err)?;
    }
    Ok(())
}

pub(crate) fn next_seq(conn: &Connection, name: &str) -> Result<u64, ProblemDetails> {
    conn.execute(
        "INSERT INTO sdk_sequences (name, next_val) VALUES (?1, 1)
         ON CONFLICT(name) DO UPDATE SET next_val = next_val + 1",
        params![name],
    )
    .map_err(sql_err)?;
    let val: i64 = conn
        .query_row(
            "SELECT next_val FROM sdk_sequences WHERE name = ?1",
            params![name],
            |r| r.get(0),
        )
        .map_err(sql_err)?;
    u64::try_from(val).map_err(|_| {
        ProblemDetails::from_code("aifina.infra.seq_overflow", "negative sequence value")
            .with_status(500)
    })
}

pub(crate) fn sql_err(err: rusqlite::Error) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.sqlite_error", err.to_string()).with_status(500)
}

pub(crate) fn json_err(err: serde_json::Error) -> ProblemDetails {
    ProblemDetails::from_code("aifina.infra.json_error", err.to_string()).with_status(500)
}

pub(crate) fn checked_money_add(a: Money, b: Money) -> Result<Money, ProblemDetails> {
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

pub(crate) fn checked_money_sub(a: Money, b: Money) -> Result<Money, ProblemDetails> {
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

pub(crate) fn checked_qty_add(a: QtyMicro, b: QtyMicro) -> Result<QtyMicro, ProblemDetails> {
    a.raw().checked_add(b.raw()).map(QtyMicro).ok_or_else(|| {
        ProblemDetails::from_code("aifina.stock.qty_overflow", "quantity overflow").with_status(422)
    })
}

pub(crate) fn checked_qty_sub(a: QtyMicro, b: QtyMicro) -> Result<QtyMicro, ProblemDetails> {
    a.raw().checked_sub(b.raw()).map(QtyMicro).ok_or_else(|| {
        ProblemDetails::from_code("aifina.stock.qty_overflow", "quantity underflow")
            .with_status(422)
    })
}

pub(crate) fn dim_key(dims: &BTreeMap<String, String>) -> String {
    dims.iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("|")
}

pub(crate) fn matches_filter(
    dims: &BTreeMap<String, String>,
    filter: &BTreeMap<String, String>,
) -> bool {
    filter.iter().all(|(k, v)| dims.get(k) == Some(v))
}

pub(crate) fn paginate<T: Clone>(
    items: Vec<T>,
    limit: u32,
) -> erp_sdk_core::PageResponse<T> {
    let take = usize::try_from(limit.max(1)).unwrap_or(50);
    let has_more = items.len() > take;
    let total = u64::try_from(items.len()).unwrap_or(0);
    erp_sdk_core::PageResponse {
        items: items.into_iter().take(take).collect(),
        page: erp_sdk_core::PageInfo {
            next_cursor: None,
            prev_cursor: None,
            has_more,
            total_estimate: Some(total),
        },
    }
}

pub(crate) fn read_guard_mode(
    conn: &Connection,
    register_key: &str,
) -> Result<BalanceGuardMode, ProblemDetails> {
    let mode: Option<String> = conn
        .query_row(
            "SELECT guard_mode FROM sdk_accum_guards WHERE register_key = ?1",
            params![register_key],
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_err)?;
    Ok(match mode.as_deref() {
        Some("allow_negative") => BalanceGuardMode::AllowNegative,
        _ => BalanceGuardMode::ForbidNegative,
    })
}
