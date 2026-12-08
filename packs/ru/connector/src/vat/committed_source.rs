//! Pinned document and reporting amounts for statutory postings and subsequent deductions.

use aifina_core::{BusinessDate, DocumentId, Money, ProblemDetails, TaxId};
use aifina_ledger::domain::settlement::TelescopicVatAllocator;
use aifina_tax::{adapters::events::read_committed_quote, domain::quote::total};

use super::{
    codec::{derive_committed_amounts, err_pd, map_db_error},
    dispatch_dto::CommittedTaxSource,
    row_codec::SqlRow,
};

impl CommittedTaxSource {
    pub(super) fn from_event(row: &SqlRow) -> Result<Self, ProblemDetails> {
        let (rules, quote) = read_committed_quote(row.text("context_snapshot_jcs")?)?;
        let currency = quote.basis.amount.currency;
        let mut policy = None;
        for leg in &quote.legs {
            let rule = rules
                .get(&leg.rule_id)
                .ok_or_else(|| map_db_error("missing committed rule"))?;
            let key = (
                rule.rule_code.as_str(),
                rule.rate_num,
                rule.rate_den,
                rule.rounding_mode,
            );
            if policy.replace(key).is_some_and(|previous| previous != key) {
                return Err(err_pd(
                    422,
                    "aifina.tax.invalid_vat_rate_code",
                    "book row requires a single VAT rule",
                ));
            }
        }
        let base = if quote.legs.is_empty() {
            quote.basis.amount
        } else {
            total(currency, quote.legs.iter().map(|l| l.base))?
        };
        let tax = total(currency, quote.legs.iter().map(|l| l.tax))?;
        let reporting_vat = total(
            quote.basis.reporting_amount.currency,
            quote.legs.iter().map(|l| l.reporting_tax),
        )?;
        let (net, vat, gross, vat_rate_code) =
            derive_committed_amounts(policy.map(|(code, n, d, _)| (code, n, d)), base, tax)?;
        Ok(Self {
            tax_event_id: TaxId::parse(row.text("tax_event_id")?).map_err(map_db_error)?,
            source_doc_id: DocumentId::parse(row.text("source_doc_id")?).map_err(map_db_error)?,
            filing_unit_id: TaxId::parse(row.text("filing_unit_id")?).map_err(map_db_error)?,
            economic_date: BusinessDate::parse(row.text("economic_date")?).map_err(map_db_error)?,
            reporting_period: row.s("reporting_period")?,
            net,
            vat,
            reporting_vat,
            rounding: policy.map(|(_, _, _, rounding)| rounding),
            gross,
            vat_rate_code,
        })
    }

    /// Reporting amount of one tranche. Cumulative rounding preserves the committed total
    /// across arbitrary splits, including the final minor unit.
    pub(super) fn reporting_share(
        &self,
        allocated: Money,
        take: Money,
    ) -> Result<Money, ProblemDetails> {
        let rounding = self
            .rounding
            .ok_or_else(|| map_db_error("missing committed tax rule"))?;
        TelescopicVatAllocator::allocate_cumulative_slice(
            self.vat,
            self.reporting_vat,
            allocated,
            take,
            rounding,
        )
    }
}
