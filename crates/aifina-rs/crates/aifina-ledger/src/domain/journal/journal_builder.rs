//! Typed journal group and validation before sequence allocation.
use super::{ReconBridgeCode, invalid};
use crate::domain::coa::{
    AccountPolicyValidator, AccountVersion, BookScope, CorrespondencePair, LegInput, LegSide,
    ReportingRole,
};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, MAX_GL_MINOR, Money, PrefixedUlid, ProblemDetails,
    QtyMicro, domain::temporal::TemporalSlice,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// One economic event and all its book emissions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PostingGroup {
    /// Original business document when applicable.
    pub document_id: Option<DocumentId>,
    /// Effective recognition date.
    pub economic_date: BusinessDate,
    /// Date of signature.
    pub doc_signed_on: BusinessDate,
    /// Actual electronic receipt date, if evidenced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edo_received_on: Option<BusinessDate>,
    /// Date determining the financial posting period.
    pub occurred_on: BusinessDate,
    /// Applicable income tax period.
    pub tax_period_nu: Option<String>,
    /// Applicable value-added tax period.
    pub vat_period: Option<String>,
    /// Main or additional tax sheet.
    pub vat_sheet_kind: Option<String>,
    /// Functional currency for all book emissions.
    pub functional_currency: CurrencyCode,
    /// Reason for the set of book emissions.
    pub recon_bridge_code: ReconBridgeCode,
    /// Each required book occurs exactly once.
    pub entries: Vec<JournalEntry>,
}
impl PostingGroup {
    fn validate_tax_periods(&self) -> Result<(), ProblemDetails> {
        let valid_period = |period: &str| {
            let Some((year, part)) = period.split_once('-') else {
                return false;
            };
            year.len() == 4
                && year.bytes().all(|b| b.is_ascii_digit())
                && matches!(
                    part,
                    "01" | "02"
                        | "03"
                        | "04"
                        | "05"
                        | "06"
                        | "07"
                        | "08"
                        | "09"
                        | "10"
                        | "11"
                        | "12"
                        | "Q1"
                        | "Q2"
                        | "Q3"
                        | "Q4"
                        | "Y"
                )
        };
        let has_tax = self
            .entries
            .iter()
            .any(|e| e.lines.iter().any(|l| l.nu_amount.minor != 0));
        if self
            .tax_period_nu
            .as_deref()
            .is_some_and(|p| !valid_period(p))
            || (has_tax && self.tax_period_nu.is_none())
        {
            return Err(invalid("income tax valuation requires a tax period"));
        }
        if self.vat_period.as_deref().is_some_and(|p| !valid_period(p))
            || self.vat_period.is_some() != self.vat_sheet_kind.is_some()
            || self
                .vat_sheet_kind
                .as_deref()
                .is_some_and(|s| !matches!(s, "main" | "additional_sheet"))
            || (self.recon_bridge_code == ReconBridgeCode::VatExtractionBridge
                && self.vat_period.is_none())
        {
            return Err(invalid("invalid value-added tax period or sheet"));
        }
        Ok(())
    }
}
/// Ordered lines and explicit allocations in one book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JournalEntry {
    /// Emission book.
    pub book_code: BookScope,
    /// Book-specific effective posting date when books diverge (defaults to group `occurred_on`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub occurred_on: Option<BusinessDate>,
    /// Position determines the one-based persisted line number.
    pub lines: Vec<JournalLine>,
    /// Correspondences of this entry only.
    pub pairs: Vec<JournalPair>,
}
impl JournalEntry {
    /// Effective posting date for this book emission.
    #[must_use]
    pub const fn effective_occurred_on(&self, group: &PostingGroup) -> BusinessDate {
        match self.occurred_on {
            Some(date) => date,
            None => group.occurred_on,
        }
    }
}
/// Four signed measures and historical accounting dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JournalLine {
    /// Account version, transaction and base amounts, side and analytical slots.
    pub leg: LegInput,
    /// Tax valuation in functional currency.
    pub nu_amount: Money,
    /// Signed physical quantity.
    pub qty_micro: QtyMicro,
    /// Canonical extra-dimension tuple referenced by storage.
    pub dimension_set_id: Option<PrefixedUlid>,
    /// Profit/equity origin of a tax difference.
    pub pbu18_origin: Option<String>,
    /// Optional pack classification of tax difference.
    pub tax_diff_code: Option<String>,
    /// Tax calculation trace.
    pub tax_calculation_id: Option<PrefixedUlid>,
}
impl JournalLine {
    /// Transaction, functional, tax, and quantity measures in stable order.
    pub fn measures(&self) -> [i64; 4] {
        [
            self.leg.amount.minor,
            self.leg.base_amount.minor,
            self.nu_amount.minor,
            self.qty_micro.raw(),
        ]
    }
}
/// Signed allocation between two one-based line numbers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JournalPair {
    /// Debit endpoint.
    pub debit_line_no: u16,
    /// Credit endpoint.
    pub credit_line_no: u16,
    /// Signed allocated base value.
    pub base_amount: Money,
    /// Tax allocation need not equal both endpoint tax valuations.
    pub nu_amount: Money,
}
/// Domain validation shared by both stores.
pub struct JournalBuilder;
impl JournalBuilder {
    /// Build a checked profit vector. Historical reversals use the original version.
    pub fn build(
        group: &PostingGroup,
        accounts: &BTreeMap<PrefixedUlid, AccountVersion>,
        known_at_ms: i64,
        reversal: Option<super::storno::StornoMode>,
    ) -> Result<BTreeMap<BookScope, i128>, ProblemDetails> {
        Self::build_with_line_reversals(group, accounts, known_at_ms, reversal, &[])
    }

    /// Build a checked profit vector with optional per-line red-reversal flags (used by 4-leg
    /// `settlement_reclass` entries that mix red storno legs and positive reclass legs).
    pub fn build_with_line_reversals(
        group: &PostingGroup,
        accounts: &BTreeMap<PrefixedUlid, AccountVersion>,
        known_at_ms: i64,
        reversal: Option<super::storno::StornoMode>,
        per_entry_red_lines: &[Vec<bool>],
    ) -> Result<BTreeMap<BookScope, i128>, ProblemDetails> {
        Self::build_with_options(
            group,
            accounts,
            known_at_ms,
            reversal,
            per_entry_red_lines,
            false,
        )
    }

    /// Build a checked profit vector with optional per-line red flags and FX revaluation emission rules.
    pub fn build_with_options(
        group: &PostingGroup,
        accounts: &BTreeMap<PrefixedUlid, AccountVersion>,
        known_at_ms: i64,
        reversal: Option<super::storno::StornoMode>,
        per_entry_red_lines: &[Vec<bool>],
        is_fx_revaluation: bool,
    ) -> Result<BTreeMap<BookScope, i128>, ProblemDetails> {
        group.validate_tax_periods()?;
        let mut profits = BTreeMap::new();
        let entry_red = reversal == Some(super::storno::StornoMode::RedNegative);
        for (entry_idx, entry) in group.entries.iter().enumerate() {
            if entry.lines.len() > 9000 {
                return Err(invalid("line number exceeds 9000"));
            }
            let red_flags: Vec<bool> = match per_entry_red_lines.get(entry_idx) {
                Some(flags) if !flags.is_empty() => {
                    if flags.len() != entry.lines.len() {
                        return Err(invalid("line reversal flags length mismatch"));
                    }
                    flags.clone()
                }
                _ => vec![entry_red; entry.lines.len()],
            };
            let mut endpoints = Vec::new();
            let mut used = BTreeSet::new();
            let mut sums = vec![0_i128; entry.lines.len()];
            for pair in &entry.pairs {
                let dr = usize::from(pair.debit_line_no).checked_sub(1);
                let cr = usize::from(pair.credit_line_no).checked_sub(1);
                let (Some(d), Some(c)) = (dr, cr) else {
                    return Err(invalid("line numbers start at one"));
                };
                if d >= sums.len() || c >= sums.len() || !used.insert((d, c)) {
                    return Err(invalid("invalid or duplicate pair"));
                }
                if red_flags[d] != red_flags[c] {
                    return Err(invalid("correspondence pair mixes red and positive legs"));
                }
                let pair_red = red_flags[d];
                for m in [pair.base_amount, pair.nu_amount] {
                    check_sign(m.minor, pair_red)?;
                    if m.currency != group.functional_currency {
                        return Err(invalid("pair currency mismatch"));
                    }
                }
                for i in [d, c] {
                    sums[i] = sums[i]
                        .checked_add(i128::from(pair.base_amount.minor))
                        .ok_or_else(|| invalid("pair overflow"))?;
                }
                endpoints.push(CorrespondencePair {
                    debit_leg_index: d,
                    credit_leg_index: c,
                });
            }
            let legs: Vec<_> = entry.lines.iter().map(|l| l.leg.clone()).collect();
            AccountPolicyValidator::validate_entry_legs(
                entry.book_code,
                &legs,
                accounts,
                &endpoints,
            )?;
            let mut pnl = 0_i128;
            for ((line, sum), &line_red) in entry.lines.iter().zip(sums).zip(&red_flags) {
                let leg = &line.leg;
                let av = accounts
                    .get(&leg.account_version_id)
                    .ok_or_else(|| invalid("missing account version"))?;
                let slice = TemporalSlice {
                    valid_on: entry.effective_occurred_on(group),
                    known_at_ms,
                };
                let is_historical_reversal = reversal.is_some() || line_red;
                if !is_historical_reversal
                    && !av
                        .valid
                        .visible(slice, av.recorded_at_ms, av.superseded_at_ms)
                {
                    return Err(invalid("inactive account version"));
                }
                if line.measures() == [0; 4] {
                    return Err(invalid("empty journal leg"));
                }
                for n in line.measures() {
                    check_sign(n, line_red)?;
                }
                if leg.base_amount.currency != group.functional_currency
                    || line.nu_amount.currency != group.functional_currency
                {
                    return Err(invalid("functional currency mismatch"));
                }
                if line.nu_amount.minor != 0
                    && (entry.book_code != BookScope::Rsbu
                        || (!av.is_tax_tracked && !is_fx_revaluation))
                {
                    return Err(ProblemDetails::from_code(
                        "aifina.ledger.nu_not_tracked_on_account",
                        "ERR_NU_NOT_TRACKED_ON_ACCOUNT",
                    )
                    .with_status(422));
                }
                if sum != i128::from(leg.base_amount.minor) {
                    return Err(invalid("correspondence allocation differs from line"));
                }
                if av.reporting_role == ReportingRole::PreTaxProfit {
                    let credit = if leg.side == LegSide::Credit { 1 } else { -1 };
                    pnl = pnl
                        .checked_add(i128::from(leg.base_amount.minor) * credit)
                        .ok_or_else(|| invalid("profit overflow"))?;
                }
            }
            if profits.insert(entry.book_code, pnl).is_some() {
                return Err(invalid("duplicate book emission"));
            }
        }
        let fx_rsbu_only = is_fx_revaluation
            && profits.len() == 1
            && profits.contains_key(&BookScope::Rsbu)
            && matches!(
                group.recon_bridge_code,
                ReconBridgeCode::TaxTemporaryDiff | ReconBridgeCode::ValuationPolicyDiff
            );
        if !fx_rsbu_only {
            group.recon_bridge_code.reconcile(&profits)?;
        }
        Ok(profits)
    }
}
fn check_sign(n: i64, red: bool) -> Result<(), ProblemDetails> {
    let valid = if red {
        -MAX_GL_MINOR..=0
    } else {
        0..=MAX_GL_MINOR
    };
    if !valid.contains(&n) {
        return Err(invalid("invalid signed journal measure"));
    }
    Ok(())
}
