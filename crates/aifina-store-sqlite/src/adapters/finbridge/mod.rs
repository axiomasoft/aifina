//! FinBridge storage on the caller's scoped transaction. Both engines use the
//! existing bound-statement adapter and the same portable DML.
mod accounting;
mod advance_reclassification;
mod advance_register;
pub use advance_register::AdvanceRegister;
mod capture;
use aifina_ledger::domain::journal::sealed::SealedGroup;
mod checkpoint;
pub use checkpoint::{
    LEGACY_TWO_OF_THREE_LABEL, StoredAdjustment, StoredDonorExposure, StoredExposureBasis,
    StoredExposureDiff, StoredReconciliationReceipt, THREE_WAY_SCHEMA_VERSION,
    ThreeWayReceiptRecord,
};
mod configuration;
mod evidence;
mod history;
pub use aifina_bridges::finbridge::{advance_fx_version, close_debt, lock_close};
mod exposure;
mod journal;
mod migration;
pub use journal::{JournalEvent, JournalTx};
mod apply;
mod delivery;
pub use delivery::{AwaitingStorage, DeliveryPrefix};
mod owner;
pub use owner::{LateAckRecord, OwnerLease, OwnerState, verify_local_owner};
mod receipts;
mod retained;
pub use apply::write_local;
mod claims;
mod credit;
mod recognition;
mod refund_cash;
mod settlement;
mod settlement_balances;
mod settlement_books;
mod settlement_effects;
pub use settlement_books::SettlementRegister;
/// Checks whether the signed invoice writer already issued the shipment in this scope.
pub const ISSUED_SHIPMENT: &str = include_str!("../../../sql/finbridge/issued_shipment.sql");
/// Reissuing an already posted signed shipment would duplicate its sales-book entry.
pub fn issued_shipment_conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.tax.duplicate_record",
        "FinBridge shipment already issued",
    )
    .with_status(409)
}
mod read;
mod signed_quote;
mod snapshot;
pub use read::read_local;
pub mod service;
mod stream;
use crate::standalone_db_opener::LocalImmediateTx;
pub use accounting::{BalanceKind, Schedule};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_tax::{
    adapters::dispatch::verify_org,
    ports::{Param, TaxStorePort},
};
pub use evidence::{Quarantine, QuarantineIdentity};
pub(crate) use migration::install;
use std::collections::BTreeMap;
pub use stream::{Delivery, StreamBinding, StreamProgress};

type Row = BTreeMap<String, String>;
type Result<T> = std::result::Result<T, ProblemDetails>;
fn invalid(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.finbridge.storage", detail.to_string())
}
fn id() -> Result<String> {
    PrefixedUlid::generate("ext")
        .map(|v| v.to_string())
        .map_err(invalid)
}

/// Bind the encrypted local writer to an authenticated owner.
pub async fn storage<'a>(
    tx: &'a LocalImmediateTx,
    ctx: &TenantCtx,
) -> Result<FinBridgeStore<impl TaxStorePort + 'a>> {
    FinBridgeStore::bind(
        super::tax::transaction::Transaction(tx.conn().map_err(invalid)?),
        ctx,
    )
    .await
}
/// Transaction-bound storage. Roll back the caller’s unit of work on any error.
pub struct FinBridgeStore<D> {
    db: D,
    scope: aifina_bridges::finbridge::AccountingScope,
}
impl<D: TaxStorePort> FinBridgeStore<D> {
    /// Verify ownership on the supplied data-plane transaction.
    pub async fn bind(mut db: D, ctx: &TenantCtx) -> Result<Self> {
        verify_org(&mut db, ctx).await?;
        Ok(Self {
            db,
            scope: aifina_bridges::finbridge::AccountingScope {
                tenant_id: ctx.tenant_id.clone(),
                org_id: ctx.org_id.clone(),
            },
        })
    }
    fn args(&self, rest: impl IntoIterator<Item = Param>) -> Vec<Param> {
        let mut p = vec![
            self.scope.tenant_id.as_str().into(),
            self.scope.org_id.as_str().into(),
        ];
        p.extend(rest);
        p
    }
    async fn write(&mut self, sql: &str, rest: impl IntoIterator<Item = Param>) -> Result<()> {
        let p = self.args(rest);
        if self.db.execute(sql, p).await? != 1 {
            return Err(invalid(
                "FinBridge row missing, stale or outside transaction scope",
            ));
        }
        Ok(())
    }
    async fn rows(&mut self, sql: &str, rest: impl IntoIterator<Item = Param>) -> Result<Vec<Row>> {
        let p = self.args(rest);
        self.db.rows(sql, p).await
    }
}
#[cfg(test)]
mod tests;

#[cfg(test)]
mod upgrade_tests;

#[cfg(feature = "finbridge-test-fixtures")]
pub mod fixtures;
