//! Pure simulation ports (`0` SQL/runtime/HTTP adapter types in signatures).

use crate::domain::DstFaultCode;

/// Portable sealed journal line: `(line_id, line_no, side, account_ver, amount_minor, cur)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialectJournalLine(
    pub String,
    pub i64,
    pub String,
    pub String,
    pub i64,
    pub String,
);

/// Portable sealed journal entry passed to dual-dialect backends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialectSealedEntry {
    /// Owning organization ULID.
    pub org_id: String,
    /// Entry ULID.
    pub entry_id: String,
    /// Book code (`RSBU`, `MGMT`, `MGMT_ELIM`).
    pub book_code: String,
    /// ISO `YYYY-MM-DD` date (period is `&occurred_on[..7]`).
    pub occurred_on: String,
    /// Functional currency.
    pub functional_currency: String,
    /// Optional binary attachment (`None` = SQL `NULL`, `Some(vec![])` = empty BLOB).
    pub attachment_blob: Option<Vec<u8>>,
    /// Balanced debit and credit lines.
    pub lines: Vec<DialectJournalLine>,
}

/// Pure backend port implemented by SQLite `STRICT` and PG reference adapters.
pub trait SimDialectBackend {
    /// Backend identifier.
    fn backend_name(&self) -> &'static str;
    /// Applies one sealed entry enforcing `T01..T14` and `fin_entry_seal` balance rules.
    fn apply_sealed_entry(&mut self, entry: &DialectSealedEntry) -> Result<(), String>;
    /// Computes canonical `BLAKE3(JCS(projection))`.
    fn projection_blake3_jcs(&self) -> Result<[u8; 32], String>;
}

/// Pure fault-injection seam for `DST-F01..DST-F15` and `Heal Window`.
pub trait FaultInjectionSeam {
    /// Handles a deterministic fault at `step`.
    fn inject_fault(&mut self, fault: DstFaultCode, step: usize) -> Result<(), String>;
    /// Disables faults and drains deferred state during `Heal Window`.
    fn enter_heal_window(&mut self) -> Result<(), String>;
}
