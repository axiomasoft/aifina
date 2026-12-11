//! Driver-agnostic Dual-DB bank statement ingestion, 5-level deduplication, and draft-only
//! AI categorization over `bank_statement_entry`.

pub mod categorizer;
pub mod rows;

use std::collections::BTreeSet;

use aifina_core::{DateRange, PaymentId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ports::DualDbSqlTx;

use crate::dedup::{StatementDedup, StatementScope};
use crate::domain::{BankAccountRefExt, NormalizedStatementBatch};
use crate::storage::{invalid_request, verify_org_bank_scope};

/// Result of merging a [`NormalizedStatementBatch`] into `bank_statement_entry`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatementImportSummary {
    /// Total rows stored for the account after deduplication.
    pub total_rows: usize,
    /// Number of rows inserted or updated during this import.
    pub changed_rows: usize,
    /// Settled rows awaiting downstream accounting posting.
    pub settled_unposted_ids: Vec<PrefixedUlid>,
}

/// Imports and deduplicates a [`NormalizedStatementBatch`] into `bank_statement_entry`
/// inside the active [`DualDbSqlTx`], serializing per account and booking day.
pub async fn import_statement_batch(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    connection_id: &PaymentId,
    account_id: &PrefixedUlid,
    batch: &NormalizedStatementBatch,
    close_period_end: bool,
    now_ms: i64,
) -> Result<StatementImportSummary, ProblemDetails> {
    verify_org_bank_scope(db, ctx).await?;
    batch.account.validate()?;
    DateRange::new(batch.period.start(), batch.period.end()).map_err(invalid_request)?;

    let org = ctx.org_id.as_str();
    let acc_str = account_id.as_str();
    let expected_ccy = batch.account.currency();
    let mut days = BTreeSet::from([batch.period.start(), batch.period.end()]);
    for entry in &batch.entries {
        if entry.booking_date < batch.period.start()
            || entry.booking_date > batch.period.end()
            || entry.amount.currency != expected_ccy
        {
            return Err(invalid_request(
                "inconsistent statement entry date or currency",
            ));
        }
        days.insert(entry.booking_date);
    }

    db.lock_entity(org, acc_str).await?;
    for day in &days {
        db.lock_entity(org, &format!("{acc_str}:{day}")).await?;
    }

    let scope = StatementScope {
        org: ctx.org_id.clone(),
        account: account_id.clone(),
    };
    let prior = rows::load_for_account(db, ctx, account_id).await?;
    let mut updated = StatementDedup::merge(&scope, &prior, &batch.entries, || {
        PaymentId::generate().into()
    })
    .map_err(invalid_request)?;

    if close_period_end {
        StatementDedup::close_day(&scope, batch.period.end(), &mut updated);
    }

    let mut changed_rows = 0usize;
    for (idx, row) in updated.iter().enumerate() {
        if prior.get(idx) != Some(row) {
            db.lock_entity(org, row.id.as_str()).await?;
            rows::upsert_entry(db, connection_id, &batch.account, row, now_ms).await?;
            changed_rows += 1;
        }
    }

    let settled_unposted_ids = updated
        .iter()
        .filter(|r| r.needs_posting())
        .map(|r| r.id.clone())
        .collect();
    Ok(StatementImportSummary {
        total_rows: updated.len(),
        changed_rows,
        settled_unposted_ids,
    })
}
