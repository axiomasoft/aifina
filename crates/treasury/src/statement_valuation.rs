//! Manual article revisions, rational FX valuation basis, and concurrent edit reconciliation.
//!
//! Keeps bank facts immutable and strictly separated from suggested articles,
//! accountant revisions, and rational FX equivalents (`i64` minor units + explicit
//! [`RoundingMode`]). Missing rates never fabricate equivalents, existing pinned
//! valuations are never silently overwritten by catalog updates, and multi-currency
//! totals are always partitioned by currency.

use crate::statement_import::{AttemptLineSummary, CoverageStatus, EntryDisposition};
use aifina_core::{
    ActorId, BusinessDate, CurrencyCode, Money, OrgId, PaymentId, PrefixedUlid, ProblemDetails,
    RationalRate, RoundingMode, apply_rational_rate,
};
use aifina_ports::RawBankStatementEntry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Pinned exchange rate quote with explicit nominal and rounding policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxRateQuote {
    /// Source (transaction) currency.
    pub from: CurrencyCode,
    /// Target (functional) currency.
    pub to: CurrencyCode,
    /// Effective date of the quote.
    pub rate_date: BusinessDate,
    /// Signed rational numerator in target minor units per `rate_den` source minor units.
    pub rate_num: i64,
    /// Strictly positive nominal denominator in source minor units (e.g. `100` cents per USD).
    pub rate_den: i64,
    /// Authoritative quote source identifier (e.g. `CBR`, `FIXTURE`).
    pub source: String,
    /// Explicit rounding rule applied on conversion (no implicit default).
    pub rounding: RoundingMode,
}

impl FxRateQuote {
    /// Validate quote invariants (`rate_num > 0`, `rate_den > 0`, non-empty source).
    pub fn validate(&self) -> Result<RationalRate, ProblemDetails> {
        if self.from == self.to {
            return Err(ProblemDetails::from_code(
                "aifina.bank.fx_same_currency",
                "FX quote requires distinct source and target currencies",
            )
            .with_status(422));
        }
        if self.rate_num <= 0 || self.rate_den <= 0 || self.source.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.bank.invalid_fx_quote",
                "FX quote requires positive numerator/denominator and non-empty source",
            )
            .with_status(422));
        }
        RationalRate::new(self.rate_num, self.rate_den).map_err(|e| {
            ProblemDetails::from_code("aifina.bank.invalid_fx_quote", e.to_string())
                .with_status(422)
        })
    }
}

/// Mutable quote catalog keyed by `(from, to, rate_date)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FxRateCatalog {
    quotes: BTreeMap<(CurrencyCode, CurrencyCode, BusinessDate), FxRateQuote>,
}

impl FxRateCatalog {
    /// Create an empty rate catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert or replace a validated quote for `(from, to, rate_date)`.
    pub fn insert(&mut self, quote: FxRateQuote) -> Result<(), ProblemDetails> {
        let _ = quote.validate()?;
        self.quotes
            .insert((quote.from, quote.to, quote.rate_date), quote);
        Ok(())
    }

    /// Remove the quote for `(from, to, rate_date)`, returning it if present.
    pub fn remove(
        &mut self,
        from: CurrencyCode,
        to: CurrencyCode,
        rate_date: BusinessDate,
    ) -> Option<FxRateQuote> {
        self.quotes.remove(&(from, to, rate_date))
    }

    /// Look up the exact-date quote for `(from, to, rate_date)`.
    #[must_use]
    pub fn get(
        &self,
        from: CurrencyCode,
        to: CurrencyCode,
        rate_date: BusinessDate,
    ) -> Option<&FxRateQuote> {
        self.quotes.get(&(from, to, rate_date))
    }
}

/// Immutable FX conversion snapshot tied to a specific quote and rounding rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FxValuation {
    /// Monotonic valuation sequence within this statement record.
    pub valuation_seq: u32,
    /// Unmodified bank amount in original currency.
    pub original: Money,
    /// Exact converted amount in target currency.
    pub equivalent: Money,
    /// Quote numerator used for conversion.
    pub rate_num: i64,
    /// Quote nominal denominator used for conversion.
    pub rate_den: i64,
    /// Effective date of the quote used.
    pub rate_date: BusinessDate,
    /// Authoritative source label of the quote used.
    pub source: String,
    /// Explicit rounding rule applied.
    pub rounding: RoundingMode,
    /// `true` when produced by an explicit recalculation command.
    pub explicit_recalc: bool,
}

/// Current FX valuation status for a statement row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FxValuationState {
    /// Transaction currency matches the functional currency; no conversion needed.
    NotRequired,
    /// No quote available for the requested date; no target equivalent exists.
    MissingRate {
        /// Requested target currency.
        functional_currency: CurrencyCode,
        /// Date for which no quote was found.
        requested_date: BusinessDate,
        /// Machine-readable reason code explaining the absence of an equivalent.
        reason: String,
    },
    /// Pinned valuation computed from exact rational arithmetic.
    Valued(FxValuation),
}

/// Append-only manual article revision saved by an accountant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleRevision {
    /// Monotonic revision number starting at 1.
    pub revision: u32,
    /// Authoring actor identifier.
    pub author_id: ActorId,
    /// Active role at commit time.
    pub role_id: String,
    /// Chosen accounting article / category code.
    pub article: String,
    /// Optional reconciliation match target (separate from immutable bank facts).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub match_target: Option<String>,
    /// Mandatory justification for the manual edit.
    pub reason: String,
    /// UTC timestamp in milliseconds.
    pub decided_at_ms: i64,
}

/// Statement entry record keeping bank fact, initial proposal, edits, and FX history apart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatementValuationRecord {
    /// Durable internal statement transaction ID.
    pub tx_id: PaymentId,
    /// Owning organization.
    pub org_id: OrgId,
    /// Owning bank account ID.
    pub account_id: PrefixedUlid,
    /// Source statement snapshot version.
    pub source_version: u64,
    /// Functional reporting currency for FX valuation.
    pub functional_currency: CurrencyCode,
    /// Immutable raw bank entry (amount is never altered by edits or FX).
    pub bank_fact: RawBankStatementEntry,
    /// Optional initial automated/rule proposal (distinct from accountant edits).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub article_proposal: Option<String>,
    /// Append-only accountant edit history.
    pub article_revisions: Vec<ArticleRevision>,
    /// Current FX valuation status.
    pub valuation: FxValuationState,
    /// Prior pinned valuations archived on explicit recalculation.
    pub valuation_history: Vec<FxValuation>,
    /// Latest confirmed article revision number (`0` before any manual edit).
    pub last_confirmed_revision: u32,
}

/// Rollback-safe read projection in original currency without discarding history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OriginalCurrencyView {
    /// Statement transaction ID.
    pub tx_id: PaymentId,
    /// Original immutable bank amount.
    pub original_amount: Money,
    /// Preserved article revision count.
    pub revision_count: usize,
    /// Preserved FX valuation history count (including active valuation if present).
    pub valuation_snapshot_count: usize,
    /// Reason when no functional equivalent is currently available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub missing_rate_reason: Option<String>,
}

/// Unsaved edit proposal preserved on a losing device across revocation/re-grant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingEditProposal {
    /// Base revision the device originally opened.
    pub base_revision: u32,
    /// Proposed article code.
    pub proposed_article: String,
    /// Optional proposed match target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_match_target: Option<String>,
    /// Optional conflicting amount proposed by the device (never applied to bank fact).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposed_amount: Option<Money>,
}

/// Field-level diff returned when two sessions edit the same statement version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FieldConflictDiff {
    /// Field name in camelCase wire notation.
    pub field: String,
    /// Current committed value (or immutable bank fact).
    pub current_value: Option<String>,
    /// Incoming unsaved proposal value.
    pub incoming_value: Option<String>,
    /// `true` when the field is an immutable bank fact and cannot be overwritten.
    pub immutable: bool,
}

/// Structured comparison returned on concurrent edit conflict.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleConflictComparison {
    /// Expected revision sent by the losing device.
    pub expected_revision: u32,
    /// Latest confirmed revision currently persisted.
    pub current_revision: u32,
    /// Actor who saved the winning revision.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winning_author_id: Option<ActorId>,
    /// Field-by-field differences.
    pub diffs: Vec<FieldConflictDiff>,
    /// Unsaved proposal kept separately for operator review after comparison.
    pub unsaved_proposal: PendingEditProposal,
}

/// Inputs for applying a manual article edit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArticleEditCommand {
    /// Source version observed when editing started.
    pub expected_source_version: u64,
    /// Article revision observed when editing started.
    pub expected_revision: u32,
    /// Editing actor ID.
    pub author_id: ActorId,
    /// Active role ID.
    pub role_id: String,
    /// Manual article code.
    pub article: String,
    /// Optional match target.
    pub match_target: Option<String>,
    /// Optional proposed amount (rejected if different from bank fact).
    pub proposed_amount: Option<Money>,
    /// Mandatory justification.
    pub reason: String,
    /// UTC timestamp in ms.
    pub decided_at_ms: i64,
    /// Whether the target accounting period is closed.
    pub period_closed: bool,
    /// Whether caller currently holds write/read permission.
    pub has_access: bool,
    /// Kill-switch flag for rollback safety.
    pub accept_enabled: bool,
}

/// Error returned by [`StatementValuationRecord::apply_article_edit`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArticleEditError {
    /// Access revoked, period closed, disabled, or invalid input (no sensitive data leaked).
    Problem(ProblemDetails),
    /// Concurrent edit detected; caller must compare field-level diff before reapplying.
    Conflict(ArticleConflictComparison),
}

impl StatementValuationRecord {
    /// Construct a new valuation record keeping the bank fact untouched.
    #[must_use]
    pub fn new(
        tx_id: PaymentId,
        org_id: OrgId,
        account_id: PrefixedUlid,
        source_version: u64,
        functional_currency: CurrencyCode,
        bank_fact: RawBankStatementEntry,
        article_proposal: Option<String>,
    ) -> Self {
        let valuation = if bank_fact.amount.currency == functional_currency {
            FxValuationState::NotRequired
        } else {
            FxValuationState::MissingRate {
                functional_currency,
                requested_date: bank_fact.booking_date,
                reason: "FX_RATE_NOT_EVALUATED".to_owned(),
            }
        };
        Self {
            tx_id,
            org_id,
            account_id,
            source_version,
            functional_currency,
            bank_fact,
            article_proposal,
            article_revisions: Vec::new(),
            valuation,
            valuation_history: Vec::new(),
            last_confirmed_revision: 0,
        }
    }

    /// Compute the initial FX valuation strictly without overwriting an existing valuation.
    pub fn evaluate_initial_fx(&mut self, catalog: &FxRateCatalog) -> Result<(), ProblemDetails> {
        if matches!(
            self.valuation,
            FxValuationState::NotRequired | FxValuationState::Valued(_)
        ) {
            return Ok(());
        }
        self.apply_fx_from_catalog(catalog, self.bank_fact.booking_date, false)
    }

    /// Explicitly recalculate FX valuation against `rate_date`, archiving the prior snapshot.
    pub fn recalculate_fx(
        &mut self,
        catalog: &FxRateCatalog,
        rate_date: BusinessDate,
        explicit: bool,
    ) -> Result<(), ProblemDetails> {
        if self.bank_fact.amount.currency == self.functional_currency {
            return Ok(());
        }
        if !explicit && matches!(self.valuation, FxValuationState::Valued(_)) {
            return Err(ProblemDetails::from_code(
                "aifina.bank.explicit_recalc_required",
                "existing FX valuation is pinned; explicit recalculation required",
            )
            .with_status(409));
        }
        self.apply_fx_from_catalog(catalog, rate_date, explicit)
    }

    fn apply_fx_from_catalog(
        &mut self,
        catalog: &FxRateCatalog,
        rate_date: BusinessDate,
        explicit_recalc: bool,
    ) -> Result<(), ProblemDetails> {
        let from = self.bank_fact.amount.currency;
        let to = self.functional_currency;
        let Some(quote) = catalog.get(from, to, rate_date) else {
            if let FxValuationState::Valued(prev) = std::mem::replace(
                &mut self.valuation,
                FxValuationState::MissingRate {
                    functional_currency: to,
                    requested_date: rate_date,
                    reason: format!("MISSING_FX_RATE:{from}_{to}:{rate_date}"),
                },
            ) {
                self.valuation_history.push(prev);
            }
            return Ok(());
        };
        let rate = quote.validate()?;
        let eq_minor = apply_rational_rate(self.bank_fact.amount.minor, rate, quote.rounding)
            .map_err(|e| {
                ProblemDetails::from_code("aifina.bank.fx_overflow", e.to_string()).with_status(422)
            })?;
        let equivalent = Money::new(eq_minor, to).map_err(|e| {
            ProblemDetails::from_code("aifina.bank.fx_overflow", e.to_string()).with_status(422)
        })?;
        let next_seq = self
            .valuation_history
            .len()
            .saturating_add(usize::from(matches!(
                self.valuation,
                FxValuationState::Valued(_)
            )))
            .saturating_add(1);
        let next_seq = u32::try_from(next_seq).map_err(|_| {
            ProblemDetails::from_code("aifina.bank.fx_overflow", "valuation sequence overflow")
                .with_status(422)
        })?;
        let next = FxValuation {
            valuation_seq: next_seq,
            original: self.bank_fact.amount,
            equivalent,
            rate_num: quote.rate_num,
            rate_den: quote.rate_den,
            rate_date: quote.rate_date,
            source: quote.source.clone(),
            rounding: quote.rounding,
            explicit_recalc,
        };
        if let FxValuationState::Valued(prev) =
            std::mem::replace(&mut self.valuation, FxValuationState::Valued(next))
        {
            self.valuation_history.push(prev);
        }
        Ok(())
    }

    /// Read record enforcing access revocation without leaking bank data.
    pub fn read_authorized(&self, has_access: bool) -> Result<&Self, ProblemDetails> {
        if !has_access {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "statement valuation access revoked",
            )
            .with_status(403));
        }
        Ok(self)
    }

    /// Rollback-safe view in original currency retaining complete revision and valuation history.
    #[must_use]
    pub fn original_currency_view(&self) -> OriginalCurrencyView {
        let missing_rate_reason = match &self.valuation {
            FxValuationState::MissingRate { reason, .. } => Some(reason.clone()),
            FxValuationState::NotRequired | FxValuationState::Valued(_) => None,
        };
        let active_val = usize::from(matches!(self.valuation, FxValuationState::Valued(_)));
        OriginalCurrencyView {
            tx_id: self.tx_id.clone(),
            original_amount: self.bank_fact.amount,
            revision_count: self.article_revisions.len(),
            valuation_snapshot_count: self.valuation_history.len() + active_val,
            missing_rate_reason,
        }
    }

    /// Append a manual article revision with CAS conflict comparison and bank-fact immutability.
    pub fn apply_article_edit(
        &mut self,
        cmd: ArticleEditCommand,
    ) -> Result<&ArticleRevision, ArticleEditError> {
        if !cmd.has_access {
            return Err(ArticleEditError::Problem(
                ProblemDetails::from_code(
                    "aifina.authz.access_denied",
                    "statement edit access revoked",
                )
                .with_status(403),
            ));
        }
        if !cmd.accept_enabled {
            return Err(ArticleEditError::Problem(
                ProblemDetails::from_code(
                    "aifina.bank.edit_disabled",
                    "manual article edits disabled; history remains readable",
                )
                .with_status(409),
            ));
        }
        if cmd.period_closed {
            return Err(ArticleEditError::Problem(
                ProblemDetails::from_code(
                    "aifina.ledger.period_closed",
                    "closed period cannot be rewritten by a manual statement edit",
                )
                .with_status(409),
            ));
        }
        if cmd.article.trim().is_empty() || cmd.reason.trim().is_empty() {
            return Err(ArticleEditError::Problem(
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "article and reason must be non-empty",
                )
                .with_status(422),
            ));
        }
        let amount_mismatch = cmd
            .proposed_amount
            .is_some_and(|p| p != self.bank_fact.amount);
        let version_mismatch = cmd.expected_source_version != self.source_version
            || cmd.expected_revision != self.last_confirmed_revision;
        if version_mismatch {
            let last = self.article_revisions.last();
            let mut diffs = Vec::new();
            let current_article = last
                .map(|r| r.article.clone())
                .or_else(|| self.article_proposal.clone());
            if current_article.as_deref() != Some(cmd.article.as_str()) {
                diffs.push(FieldConflictDiff {
                    field: "article".to_owned(),
                    current_value: current_article,
                    incoming_value: Some(cmd.article.clone()),
                    immutable: false,
                });
            }
            let current_target = last.and_then(|r| r.match_target.clone());
            if current_target != cmd.match_target {
                diffs.push(FieldConflictDiff {
                    field: "matchTarget".to_owned(),
                    current_value: current_target,
                    incoming_value: cmd.match_target.clone(),
                    immutable: false,
                });
            }
            if amount_mismatch && let Some(proposed) = cmd.proposed_amount {
                let current_json = serde_json::to_string(&self.bank_fact.amount).ok();
                let incoming_json = serde_json::to_string(&proposed).ok();
                diffs.push(FieldConflictDiff {
                    field: "amount".to_owned(),
                    current_value: current_json,
                    incoming_value: incoming_json,
                    immutable: true,
                });
            }
            return Err(ArticleEditError::Conflict(ArticleConflictComparison {
                expected_revision: cmd.expected_revision,
                current_revision: self.last_confirmed_revision,
                winning_author_id: last.map(|r| r.author_id.clone()),
                diffs,
                unsaved_proposal: PendingEditProposal {
                    base_revision: cmd.expected_revision,
                    proposed_article: cmd.article,
                    proposed_match_target: cmd.match_target,
                    proposed_amount: cmd.proposed_amount,
                },
            }));
        }
        if amount_mismatch {
            return Err(ArticleEditError::Problem(
                ProblemDetails::from_code(
                    "aifina.bank.fact_immutable",
                    "bank statement amount is immutable and cannot be edited",
                )
                .with_status(409),
            ));
        }
        let next_rev = self.last_confirmed_revision.checked_add(1).ok_or_else(|| {
            ArticleEditError::Problem(
                ProblemDetails::from_code("aifina.bank.revision_overflow", "revision overflow")
                    .with_status(409),
            )
        })?;
        self.article_revisions.push(ArticleRevision {
            revision: next_rev,
            author_id: cmd.author_id,
            role_id: cmd.role_id,
            article: cmd.article,
            match_target: cmd.match_target,
            reason: cmd.reason,
            decided_at_ms: cmd.decided_at_ms,
        });
        self.last_confirmed_revision = next_rev;
        self.article_revisions.last().ok_or_else(|| {
            ArticleEditError::Problem(
                ProblemDetails::from_code("aifina.internal", "missing pushed revision")
                    .with_status(500),
            )
        })
    }
}

/// Per-currency movement summary ensuring RUB and USD totals never mix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CurrencyMovementTotals {
    /// Sum of credit movements in this currency.
    pub inflow: Money,
    /// Sum of debit movements in this currency.
    pub outflow: Money,
    /// Total row count in this currency.
    pub count: usize,
    /// Count of rows lacking a functional-currency FX equivalent.
    pub missing_fx_count: usize,
}

/// Aggregate statement records strictly partitioned by original currency.
pub fn totals_by_currency(
    records: &[StatementValuationRecord],
) -> Result<BTreeMap<CurrencyCode, CurrencyMovementTotals>, ProblemDetails> {
    let mut totals: BTreeMap<CurrencyCode, CurrencyMovementTotals> = BTreeMap::new();
    for rec in records {
        let ccy = rec.bank_fact.amount.currency;
        let entry = totals.entry(ccy).or_insert_with(|| CurrencyMovementTotals {
            inflow: Money::new(0, ccy).unwrap_or(rec.bank_fact.amount),
            outflow: Money::new(0, ccy).unwrap_or(rec.bank_fact.amount),
            count: 0,
            missing_fx_count: 0,
        });
        if rec.bank_fact.is_credit {
            entry.inflow = entry
                .inflow
                .checked_add(rec.bank_fact.amount)
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.bank.fx_overflow", e.to_string())
                        .with_status(422)
                })?;
        } else {
            entry.outflow = entry
                .outflow
                .checked_add(rec.bank_fact.amount)
                .map_err(|e| {
                    ProblemDetails::from_code("aifina.bank.fx_overflow", e.to_string())
                        .with_status(422)
                })?;
        }
        entry.count += 1;
        if matches!(rec.valuation, FxValuationState::MissingRate { .. }) {
            entry.missing_fx_count += 1;
        }
    }
    Ok(totals)
}

/// Actionable description of one unprocessed line in a partial batch report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UnprocessedEntry {
    /// Zero-based position in the source batch.
    pub line_index: u32,
    /// Mutually exclusive disposition.
    pub disposition: EntryDisposition,
    /// Machine-readable reason code.
    pub reason_code: String,
    /// Permitted remediation action key.
    pub available_action: String,
}

/// Batch summary keeping counts separated and disputed-day coverage open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BatchDispositionReport {
    /// New lines selected and added.
    pub added_count: usize,
    /// Lines classified as replays of existing movements.
    pub duplicate_count: usize,
    /// Lines waiting for manual match or article resolution.
    pub pending_review_count: usize,
    /// Lines rejected from acceptance.
    pub rejected_count: usize,
    /// New lines intentionally left unselected.
    pub unselected_new_count: usize,
    /// Effective coverage status (capped at `Partial` when any line is unprocessed).
    pub coverage: CoverageStatus,
    /// `true` while disputed/pending or rejected lines keep day completeness open.
    pub disputed_days_open: bool,
    /// Actionable report of unprocessed lines (`pending_review`, `rejected`, or unselected new).
    pub unprocessed: Vec<UnprocessedEntry>,
}

/// Build a deterministic batch disposition and unprocessed-items report.
#[must_use]
pub fn summarize_batch(
    items: &[AttemptLineSummary],
    requested_coverage: CoverageStatus,
) -> BatchDispositionReport {
    let mut added_count = 0usize;
    let mut duplicate_count = 0usize;
    let mut pending_review_count = 0usize;
    let mut rejected_count = 0usize;
    let mut unselected_new_count = 0usize;
    let mut unprocessed = Vec::new();

    for item in items {
        match item.disposition {
            EntryDisposition::New if item.selected => added_count += 1,
            EntryDisposition::New => {
                unselected_new_count += 1;
                unprocessed.push(UnprocessedEntry {
                    line_index: item.line_index,
                    disposition: item.disposition,
                    reason_code: item
                        .reason_code
                        .clone()
                        .unwrap_or_else(|| "UNSELECTED_NEW".to_owned()),
                    available_action: "select_and_accept".to_owned(),
                });
            }
            EntryDisposition::Duplicate => duplicate_count += 1,
            EntryDisposition::PendingReview => {
                pending_review_count += 1;
                let reason = item
                    .reason_code
                    .clone()
                    .unwrap_or_else(|| "PENDING_REVIEW".to_owned());
                let action = if reason.contains("ARTICLE") {
                    "assign_article"
                } else {
                    "resolve_dispute"
                };
                unprocessed.push(UnprocessedEntry {
                    line_index: item.line_index,
                    disposition: item.disposition,
                    reason_code: reason,
                    available_action: action.to_owned(),
                });
            }
            EntryDisposition::Rejected => {
                rejected_count += 1;
                unprocessed.push(UnprocessedEntry {
                    line_index: item.line_index,
                    disposition: item.disposition,
                    reason_code: item
                        .reason_code
                        .clone()
                        .unwrap_or_else(|| "REJECTED".to_owned()),
                    available_action: "fix_source_and_reimport".to_owned(),
                });
            }
        }
    }

    let disputed_days_open =
        pending_review_count > 0 || rejected_count > 0 || unselected_new_count > 0;
    let coverage = if disputed_days_open && requested_coverage == CoverageStatus::Complete {
        CoverageStatus::Partial
    } else {
        requested_coverage
    };

    BatchDispositionReport {
        added_count,
        duplicate_count,
        pending_review_count,
        rejected_count,
        unselected_new_count,
        coverage,
        disputed_days_open,
        unprocessed,
    }
}

#[cfg(test)]
#[path = "statement_valuation_tests.rs"]
mod tests;
