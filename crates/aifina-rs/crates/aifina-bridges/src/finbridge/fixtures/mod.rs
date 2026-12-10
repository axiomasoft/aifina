//! Contracts for exercising signed accounting against both storage engines.
use aifina_core::{CommandReceiptId, TenantCtx, jcs_sha256_hex};
use aifina_ports::{CommandBus, CommandEnvelope};
use serde_json::Value;

pub mod facts;
/// Errors propagated by storage and accounting fixtures.
pub type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Owner-side inspection of the same database used by the application bus.
pub trait Database {
    /// Select PostgreSQL SQL form where the engines differ.
    const PG: bool;
    /// Apply fixture SQL.
    fn execute(&self, sql: &str) -> impl Future<Output = Result>;
    /// Read the first column of every selected row in query order.
    fn rows(&self, sql: &str) -> impl Future<Output = Result<Vec<String>>>;
    /// Read all columns for rollback and replay comparison.
    fn snapshot(&self, table: &str) -> impl Future<Output = Result<Vec<String>>>;
    /// Compare the ordered result with the expected values.
    fn expect(&self, sql: &str, values: &[&str]) -> impl Future<Output = Result> {
        async move {
            assert_eq!(self.rows(sql).await?, values, "{sql}");
            Ok(())
        }
    }
}

/// Send a fresh command through the fixture owner’s actual bus.
pub async fn owner(
    bus: &dyn CommandBus,
    ctx: &TenantCtx,
    op: &str,
    payload: Value,
) -> Result<Value> {
    let mut ctx = ctx.clone();
    ctx.correlation_id = CommandReceiptId::generate();
    let command = CommandEnvelope {
        command_key: op.into(),
        idempotency_key: jcs_sha256_hex(&(op, &payload))?,
        payload,
    };
    Ok(bus.dispatch(&ctx, command).await?.data)
}

/// Accounting case exercised on each supported data plane.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Case {
    /// Standard VAT accounting.
    Osno,
    /// Simplified tax and partial recognition.
    Usn,
    /// Historical credit notes after closing the quarter.
    ClosedQuarter,
    /// Signed checkpoint and month-end close.
    Checkpoint,
}

/// The discrepancy scenario leaves an April bank gap, so its books must stay open.
pub const OSNO_CASES: [Case; 2] = [Case::Osno, Case::ClosedQuarter];

/// Accounting seeds supplied by the testkit when exercising a signed service.
pub trait AccountingSetup {
    /// Seed the organization and return the original signed pack digest.
    fn seed<D: Database>(
        &self,
        db: &D,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        case: Case,
        signed_at: i64,
    ) -> impl Future<Output = Result<String>>;
    /// Install a new signed pack and check the active rounding rule.
    fn install_rounding(
        &self,
        db: &impl Database,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        signed_at: i64,
        old: &str,
        mode: &str,
    ) -> impl Future<Output = Result<String>>;
    /// Supply elections and stage inputs for the March close.
    fn month_close(
        &self,
        db: &impl Database,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
    ) -> impl Future<Output = Result>;
    /// Create a monetary open item for revaluation against the checkpoint.
    fn open_fx_item<D: Database>(
        &self,
        db: &D,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
        invoice: &str,
    ) -> impl Future<Output = Result>;
}
