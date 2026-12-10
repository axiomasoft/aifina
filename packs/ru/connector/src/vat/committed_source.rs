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
            reporting_basis: quote.basis.reporting_amount,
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

impl CommittedTaxSource {
    pub(super) fn verify_rounded_quote(
        &self,
        row: &SqlRow,
        pin: &aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate,
        reporting_gross: i64,
    ) -> Result<(), ProblemDetails> {
        use aifina_tax::domain::{
            entry_kind::EntryKind,
            quote::{Quote, Rule, rule_hash},
        };
        use serde::de::IgnoredAny;
        use std::collections::BTreeMap;
        let (_, _, rules, quote): (IgnoredAny, IgnoredAny, BTreeMap<TaxId, Rule>, Quote) =
            serde_json::from_str(row.text("context_snapshot_jcs")?).map_err(map_db_error)?;
        let rule = rules
            .iter()
            .find(|(id, _)| id.as_str() == pin.rule_version_id.as_str())
            .map(|(_, r)| r)
            .ok_or_else(|| map_db_error("capture rule version absent"))?;
        let installed: Rule = serde_json::from_str(row.text("rule_jcs")?).map_err(map_db_error)?;
        if rule_hash([rule])? != rule_hash([&installed])?
            || total(
                self.reporting_basis.currency,
                quote.legs.iter().map(|l| l.reporting_base),
            )? != self.reporting_basis
            || rule.entry_kind != EntryKind::TaxAdvance
            || rule.rate_num <= 0
            || rule.rate_num.checked_add(100) != Some(rule.rate_den)
            || rule.rule_code != row.text("tax_code")?
            || rule.rate_num != pin.rate.num()
            || rule.rate_den != pin.rate.den()
            || rule.rounding_mode != pin.rounding
            || rule_hash(rules.values())? != quote.rule_snapshot_hash
            || quote.rule_snapshot_hash != row.text("rule_snapshot_hash")?
            || quote.basis.amount != self.gross
            || quote.basis.reporting_amount.minor != reporting_gross
            || quote.legs.is_empty()
            || quote.legs.iter().any(|leg| {
                leg.rule_id.as_str() != pin.rule_version_id.as_str()
                    || leg.entry_kind != rule.entry_kind
                    || leg.tax.minor != 0
                    || leg.reporting_tax.minor != 0
            })
        {
            return Err(super::rounded_advance::mismatch(
                "committed quote does not prove a rounded taxable advance",
            ));
        }
        Ok(())
    }
}
