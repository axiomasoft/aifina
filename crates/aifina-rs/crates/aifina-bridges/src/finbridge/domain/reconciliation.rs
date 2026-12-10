//! Account-62 balances at an inclusive FinBridge cursor.
use aifina_core::{CurrencyCode, MoneyError, WireMoney};

use super::posting::{AccountingScope, ProjectionError};

/// Billium balances at one inclusive seller cursor.
#[derive(Debug)]
pub struct BalanceCheckpoint {
    /// Tenant and organization bound to the seller.
    pub scope: AccountingScope,
    /// Last included source cursor.
    pub cursor: i64,
    /// Open receivables in reconciliation currency.
    pub open_ar: WireMoney,
    /// Unapplied cash in the same currency.
    pub unapplied_cash: WireMoney,
}

/// Signed movements in the reporting currency, as read in the scoped snapshot.
#[derive(Debug, Clone, Copy)]
pub enum BalanceEffect {
    /// Signed debit balance movement on 62.01.
    Ar(i64),
    /// Portion of 62.01 movement attributable to net FX revaluation.
    NetFx(i64),
    /// Signed credit balance movement on 62.02.
    Cash(i64),
    /// Open quarantine AR and cash adjustments as of the cutoff.
    OpenQuarantine {
        /// AR adjustment.
        ar: i64,
        /// Unapplied cash adjustment.
        cash: i64,
    },
}

/// Provenance of one reconciliation input.
pub struct BalanceRow<'a> {
    /// Verified ledger scope.
    pub scope: &'a AccountingScope,
    /// Origin recorded on the journal or quarantine entry.
    pub origin: &'a str,
    /// Cursor of the corresponding fact.
    pub cursor: i64,
    /// Unit of the effect.
    pub currency: CurrencyCode,
    /// Signed contribution to the equation.
    pub effect: BalanceEffect,
}

/// Reconciliation evidence and deltas for a single checkpoint.
#[derive(Debug)]
pub struct Reconciliation {
    /// Scope, currency, watermark and donor balances used.
    pub checkpoint: BalanceCheckpoint,
    /// GL debit balance for 62.01, including FX.
    pub gl_ar: i64,
    /// FX component of the debit balance.
    pub net_fx: i64,
    /// GL credit balance for 62.02.
    pub gl_cash: i64,
    /// Open quarantine receivables effect.
    pub quarantine_ar: i64,
    /// Open quarantine cash effect.
    pub quarantine_cash: i64,
    /// Unexplained difference on 62.01.
    pub delta_6201: i64,
    /// Unexplained difference on 62.02.
    pub delta_6202: i64,
}
impl Reconciliation {
    /// Either account differs from its adjusted subledger.
    pub fn drift_detected(&self) -> bool {
        self.delta_6201 != 0 || self.delta_6202 != 0
    }
}

/// Compare Billium and ledger balances from the same scope, origin and inclusive cursor.
/// Accumulate in wide integers so signed adjustments may cancel independent of row order.
pub fn reconcile<'a>(
    checkpoint: BalanceCheckpoint,
    rows: impl IntoIterator<Item = BalanceRow<'a>>,
) -> Result<Reconciliation, ProjectionError> {
    if checkpoint.cursor < 0 {
        return Err(ProjectionError::State("negative reconciliation watermark"));
    }
    let currency = checkpoint.open_ar.currency;
    let cash = checkpoint.unapplied_cash.minor_in(currency)?;
    let (mut gl_ar, mut gl_cash, mut fx, mut qar, mut qcash) =
        (0_i128, 0_i128, 0_i128, 0_i128, 0_i128);
    let add = |total: &mut i128, value: i64| -> Result<(), MoneyError> {
        *total = total
            .checked_add(i128::from(value))
            .ok_or(MoneyError::Overflow)?;
        Ok(())
    };
    for row in rows {
        if row.scope != &checkpoint.scope
            || row.cursor > checkpoint.cursor
            || row.origin != "finbridge"
            || row.currency != currency
        {
            continue;
        }
        if row.cursor <= 0 {
            return Err(ProjectionError::State("invalid source fact cursor"));
        }
        match row.effect {
            BalanceEffect::Ar(n) => add(&mut gl_ar, n)?,
            BalanceEffect::NetFx(n) => add(&mut fx, n)?,
            BalanceEffect::Cash(n) => add(&mut gl_cash, n)?,
            BalanceEffect::OpenQuarantine { ar, cash } => {
                add(&mut qar, ar)?;
                add(&mut qcash, cash)?;
            }
        }
    }
    let narrow = |n| i64::try_from(n).map_err(|_| MoneyError::Overflow);
    Ok(Reconciliation {
        gl_ar: narrow(gl_ar)?,
        net_fx: narrow(fx)?,
        gl_cash: narrow(gl_cash)?,
        quarantine_ar: narrow(qar)?,
        quarantine_cash: narrow(qcash)?,
        delta_6201: narrow(i128::from(checkpoint.open_ar.minor) - (gl_ar - fx) - qar)?,
        delta_6202: narrow(i128::from(cash) - gl_cash - qcash)?,
        checkpoint,
    })
}
