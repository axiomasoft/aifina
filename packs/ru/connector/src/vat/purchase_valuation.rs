//! Reconcile prior deductions against sealed statutory debits before claiming another tranche.

use aifina_core::{CurrencyCode, Money, ProblemDetails};
use aifina_ledger::domain::settlement::TelescopicVatAllocator;

use super::{
    codec::{err_pd, map_db_error},
    dispatch_dto::CommittedTaxSource,
    row_codec::SqlRow,
    sql_repo::{Args, SqlRuVatRepo, VatSqlDriver},
};
use crate::ports::RuVatDeductionCap;

fn mismatch() -> ProblemDetails {
    err_pd(
        409,
        "aifina.tax.deduction_valuation_mismatch",
        "purchase book, deduction cap and sealed statutory valuation do not reconcile",
    )
}

impl<D: VatSqlDriver> SqlRuVatRepo<D> {
    pub(super) async fn prior_purchase_reporting(
        &mut self,
        cap: &RuVatDeductionCap,
        source: &CommittedTaxSource,
    ) -> Result<Money, ProblemDetails> {
        if self.0.org_id() != &cap.org_id || cap.orig_vat != source.vat {
            return Err(mismatch());
        }
        self.0.lock_tax_unit(&source.filing_unit_id).await?;
        let reversal = self.fetch_opt(
            "SELECT id FROM tax_event WHERE org_id=$1 AND reverses_event_id=$2 AND event_status='REVERSED'",
            Args::default().ts(&[cap.org_id.as_str(), source.tax_event_id.as_str()]).0,
        ).await?;
        if reversal.is_some() {
            return Err(mismatch());
        }
        // Every posted storno allocates its sequence on this row before it changes the line
        // ceilings. Read the ceilings in a new statement after acquiring the same writer lock.
        if cap.cum_deducted.minor > 0
            && self
                .fetch_opt(
                    "SELECT committed_seq FROM fin_journal_sequence WHERE org_id=$1 FOR UPDATE",
                    Args::default().t(cap.org_id.as_str()).0,
                )
                .await?
                .is_none()
        {
            return Err(mismatch());
        }
        let rows = self
            .0
            .fetch_all(
                include_str!("../../sql/purchase/sealed_deductions.sql"),
                Args::default()
                    .ts(&[
                        self.0.org_id().as_str(),
                        cap.vat_invoice_id.as_str(),
                        source.source_doc_id.as_str(),
                        source.filing_unit_id.as_str(),
                    ])
                    .0,
            )
            .await?;
        sealed_reporting(&rows, cap.cum_deducted, source.reporting_vat.currency)
    }
}

fn sealed_reporting(
    rows: &[SqlRow],
    prior_claim: Money,
    reporting_currency: CurrencyCode,
) -> Result<Money, ProblemDetails> {
    let mut claimed = Money::zero(prior_claim.currency);
    let mut reported = Money::zero(reporting_currency);
    for r in rows {
        let amount = r.i("deductible_vat_minor")?;
        if amount <= 0
            || r.b("reused")?
            || r.i("invalid_leg")? != 0
            || r.text("currency_code")? != claimed.currency.as_str()
            || r.text("functional_currency")? != reported.currency.as_str()
            || r.oi("debit_minor")? != Some(amount)
        {
            return Err(mismatch());
        }
        claimed = claimed
            .checked_add(Money::new(amount, claimed.currency).map_err(|_| mismatch())?)
            .map_err(|_| mismatch())?;
        reported = reported
            .checked_add(Money::new(r.i("base_minor")?, reported.currency).map_err(|_| mismatch())?)
            .map_err(|_| mismatch())?;
    }
    if claimed != prior_claim {
        return Err(mismatch());
    }
    Ok(reported)
}

impl CommittedTaxSource {
    pub(super) fn deduction_reporting(
        &self,
        cumulative: Money,
        already_sealed: Money,
    ) -> Result<Money, ProblemDetails> {
        let rounding = self
            .rounding
            .ok_or_else(|| map_db_error("missing committed tax rule"))?;
        let target = TelescopicVatAllocator::allocate_measure_slice(
            cumulative,
            self.vat,
            self.reporting_vat,
            rounding,
        )?;
        let remaining = target.checked_sub(already_sealed).map_err(|_| mismatch())?;
        if remaining.minor < 0 {
            return Err(mismatch());
        }
        Ok(remaining)
    }
}

#[cfg(test)]
mod tests;
