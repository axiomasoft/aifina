//! Concrete FinBridge movements. Amounts and tax policy come from verified inputs.
use super::{FactDetails, FactType, ValidatedFact, deferred_revenue, posting::*};
use aifina_core::{Money, MoneyError};
use aifina_ledger::domain::{
    coa::AccountPolicyValidator,
    settlement::{PeriodLockState, PinnedAdvanceVatCoordinator, TelescopicVatAllocator},
};
use aifina_tax::domain::entry_kind::EntryKind;

use ProjectionError::State;

fn advance(state: &PostingState) -> Result<&LotBalance, ProjectionError> {
    state
        .lot
        .as_ref()
        .ok_or(State("remaining advance required"))
}

pub(in crate::finbridge) fn vat_basis<'a>(
    fact: &FactDetails,
    state: &'a PostingState,
    original: Option<&'a OriginalEffect>,
) -> Result<&'a VatRule, ProjectionError> {
    use FactType::*;
    match (fact.fact_type, original) {
        (CreditNoteIssued, Some(OriginalEffect::Invoice { vat, balance, .. }))
            if balance.gross.currency == state.currency
                && Some(&balance.invoice_ref) == fact.original_fact_ref.as_ref() =>
        {
            Ok(vat)
        }
        (AllocationReversed, Some(OriginalEffect::Allocation(lot))) => Ok(&lot.rule),
        (RefundSucceeded, Some(OriginalEffect::Fact(PaymentCaptured))) => {
            let lot = advance(state)?;
            if Some(&lot.payment_ref) != fact.original_fact_ref.as_ref() {
                return Err(State("refund lot differs from original payment"));
            }
            Ok(&lot.rule)
        }
        (AllocationApplied | ExposureOverCapture, _) => Ok(&advance(state)?.rule),
        (CreditNoteIssued | AllocationReversed | RefundSucceeded, _) => {
            Err(State("incompatible original posting"))
        }
        _ => Ok(&state.vat),
    }
}

fn negative(m: Money) -> Result<Money, MoneyError> {
    Money::zero(m.currency).checked_sub(m)
}

fn cash(fact: &FactDetails) -> Result<&'static str, ProjectionError> {
    match fact.settlement_channel.as_deref() {
        Some("bank_wire") => Ok("51"),
        Some("card_acquiring" | "sbp") => Ok("57.03"),
        _ => Err(State("cash settlement channel required")),
    }
}

fn vat_amount(rule: &VatRule, gross: Money) -> Result<Money, ProjectionError> {
    let vat = AccountPolicyValidator::allocate_monetary_share(
        gross,
        rule.pinned.rate,
        rule.pinned.rounding,
    )?;
    if !(0..=gross.minor).contains(&vat.minor) {
        return Err(State("VAT outside gross amount"));
    }
    Ok(vat)
}

fn lot_slice(lot: &LotBalance, gross: Money) -> Result<Money, ProjectionError> {
    if lot.vat.minor > lot.gross.minor || lot.payment_ref.is_empty() {
        return Err(State("invalid original lot"));
    }
    let slice = TelescopicVatAllocator::allocate_vat_slice(
        gross,
        lot.gross,
        lot.vat,
        lot.rule.pinned.rounding,
    )?;
    if slice.minor > gross.minor {
        return Err(State("VAT slice exceeds cleared gross"));
    }
    Ok(slice)
}

impl PostingPlan {
    fn pair(&mut self, debit: &'static str, credit: &'static str, amount: Money) {
        if amount.minor != 0 {
            self.movements.push(Movement::new(debit, credit, amount));
        }
    }

    fn register(&mut self, kind: EntryKind, kvo: &'static str, amount: Money, column_7a: bool) {
        self.vat_entry = Some(VatEntry {
            kind,
            kvo,
            amount,
            column_7a,
            quarter: PinnedAdvanceVatCoordinator::vat_period_for_date(self.posting_date),
        });
    }

    fn change_lot(&mut self, reference: &str, gross: Money, vat: Money) {
        self.lot = Some(LotChange {
            payment_ref: reference.into(),
            gross,
            vat,
        });
    }

    fn invoice(
        &mut self,
        fact: &FactDetails,
        gross: Money,
        individual: bool,
    ) -> Result<(), ProjectionError> {
        let vat = vat_amount(&self.vat_rule, gross)?;
        let kvo = match fact.revenue_recognition_policy.as_deref() {
            Some("IMMEDIATE_ON_ISSUE") => {
                self.pair("62.01", "90.01.1", gross);
                self.pair("90.03", "68.02", vat);
                if individual { "26" } else { "01" }
            }
            Some("UPFRONT_ACT_DEFERRED_98_01") => {
                self.pair("62.01", "98.01", gross);
                self.pair("98.01", "68.02", vat);
                let period = fact
                    .service_period
                    .as_ref()
                    .ok_or(State("service interval required"))?;
                self.schedule = deferred_revenue::schedule(gross.checked_sub(vat)?, period)?;
                "01"
            }
            _ => return Err(State("invoice recognition policy required")),
        };
        self.register(EntryKind::TaxOutput, kvo, vat, false);
        self.invoice_balance = Some(InvoiceBalance {
            invoice_ref: self.source_fact_ref.clone(),
            gross,
            vat,
        });
        self.settled_advances.clone_from(&fact.settled_advance_refs);
        Ok(())
    }

    fn credit_note(
        &mut self,
        gross: Money,
        original: Option<&OriginalEffect>,
    ) -> Result<(), ProjectionError> {
        let Some(OriginalEffect::Invoice {
            period,
            balance,
            pending_recognition,
            ..
        }) = original
        else {
            return Err(State("linked invoice required"));
        };
        if period.lock_epoch < 1 {
            return Err(State("missing source-period lock epoch"));
        }
        self.original_period = Some(period.clone());
        let vat = TelescopicVatAllocator::allocate_vat_slice(
            gross,
            balance.gross,
            balance.vat,
            self.vat_rule.pinned.rounding,
        )?;
        let remaining_gross = balance.gross.checked_sub(gross)?;
        let remaining_vat = balance.vat.checked_sub(vat)?;
        if vat.minor > gross.minor || remaining_vat.minor > remaining_gross.minor {
            return Err(State("invoice VAT exceeds corresponding gross"));
        }
        self.invoice_balance = Some(InvoiceBalance {
            invoice_ref: balance.invoice_ref.clone(),
            gross: remaining_gross,
            vat: remaining_vat,
        });
        match period.state {
            PeriodLockState::Open => {
                let (revenue, vat_debit) = if let Some(pending) = pending_recognition {
                    let net = gross.checked_sub(vat)?;
                    let (installments, recognized) =
                        deferred_revenue::reduce_pending(net, pending)?;
                    self.schedule_reduction = Some(ScheduleReduction {
                        invoice_ref: balance.invoice_ref.clone(),
                        installments,
                    });
                    // Reverse any credited revenue that has already left 98.01.
                    self.pair("98.01", "90.01.1", negative(recognized)?);
                    ("98.01", "98.01")
                } else {
                    ("90.01.1", "90.03")
                };
                self.pair("62.01", revenue, negative(gross)?);
                self.pair(vat_debit, "68.02", negative(vat)?);
            }
            PeriodLockState::HardClosed if self.posting_date > period.dates.end() => {
                self.pair("91.02", "62.01", gross);
                self.pair("68.02", "91.01", vat);
            }
            _ => {
                return Err(State(
                    "original period requires an admitted correction route",
                ));
            }
        }
        self.ukd_version = Some("5.02");
        self.register(EntryKind::TaxInput, "18", vat, false);
        Ok(())
    }
}

pub(in crate::finbridge) fn plan(
    fact: &ValidatedFact,
    scope: &AccountingScope,
    state: &PostingState,
    original: Option<&OriginalEffect>,
    rule: &VatRule,
    advance_vat_hints: AdvanceVatHints,
) -> Result<PostingPlan, ProjectionError> {
    use FactType::*;
    let d = fact.details();
    let amount = d.ledger_money()?;
    let gross = if d.fact_type == CreditNoteIssued && amount.minor < 0 {
        negative(amount)?
    } else {
        amount
    };
    if gross.currency != state.currency || gross.minor <= 0 {
        return Err(State(
            "positive fact magnitude in posting currency required",
        ));
    }
    let period = &state.target_period;
    let date = state.posting_date;
    if period.lock_epoch < 1
        || period.state != PeriodLockState::Open
        || !(period.dates.start()..=period.dates.end()).contains(&date)
        || date < d.economic_date
        || (date != d.economic_date
            && !matches!(original, Some(OriginalEffect::Invoice { period, .. }) if d.fact_type == CreditNoteIssued && period.state == PeriodLockState::HardClosed))
    {
        return Err(State("posting date outside admitted period"));
    }
    if d.contract_ref.is_some() != state.dimensions.contract.is_some()
        || state
            .dimensions
            .contract
            .as_ref()
            .is_some_and(|id| id.prefix() != "cnt")
        || d.external_legal_doc_id.is_some() != state.dimensions.legal_document.is_some()
    {
        return Err(State("incomplete external identity mapping"));
    }
    use aifina_ledger::domain::periods::statutory_policy::require_sha256_hex;
    require_sha256_hex("packSha256", &rule.pinned.pack_sha256)?;
    require_sha256_hex("ruleSnapshotHash", &rule.pinned.rule_snapshot_hash)?;
    if !(0..=rule.pinned.rate.den()).contains(&rule.pinned.rate.num()) {
        return Err(State("invalid pinned gross VAT basis"));
    }
    let mut p = PostingPlan {
        scope: scope.clone(),
        source_fact_ref: d.source_fact_ref.clone(),
        economic_digest: fact.economic_content_sha256().into(),
        dimensions: state.dimensions.clone(),
        vat_rule: rule.clone(),
        target_period: period.clone(),
        posting_date: date,
        original_period: None,
        movements: Vec::new(),
        vat_entry: None,
        lot: None,
        invoice_balance: None,
        income: None,
        schedule: Vec::new(),
        schedule_reduction: None,
        advance_vat_hints,
        settled_advances: Vec::new(),
        ukd_version: None,
        observation: None,
    };
    match d.fact_type {
        PaymentCaptured => {
            let vat = vat_amount(rule, gross)?;
            p.pair(cash(d)?, "62.02", gross);
            p.pair("76.АВ", "68.02", vat);
            p.register(EntryKind::TaxAdvance, "02", vat, false);
            p.change_lot(&d.source_fact_ref, gross, vat);
            if state.simplified_tax {
                p.income = Some(DatedAmount {
                    date: state
                        .bank_credit_date
                        .ok_or(State("bank credit date required"))?,
                    amount: gross.checked_sub(vat)?,
                });
            }
        }
        RefundSucceeded | AllocationApplied | ExposureOverCapture => {
            let lot = advance(state)?;
            let vat = lot_slice(lot, gross)?;
            p.change_lot(&lot.payment_ref, negative(gross)?, negative(vat)?);
            if d.fact_type == ExposureOverCapture {
                p.pair("62.02", "76.09", gross);
                p.pair("76.АВ", "68.02", negative(vat)?);
            } else {
                let refund = d.fact_type == RefundSucceeded;
                p.pair("62.02", if refund { cash(d)? } else { "62.01" }, gross);
                p.pair("68.02", "76.АВ", vat);
                p.register(EntryKind::TaxInput, "22", vat, !refund);
                if refund && state.simplified_tax {
                    p.income = Some(DatedAmount {
                        date: d.economic_date,
                        amount: vat.checked_sub(gross)?,
                    });
                }
            }
        }
        InvoiceIssued => p.invoice(d, gross, state.individual_buyer)?,
        CreditNoteIssued => p.credit_note(gross, original)?,
        WriteOffRecorded => {
            p.pair(
                if state.use_reserve { "63" } else { "91.02" },
                "62.01",
                gross,
            );
            p.observation = Some(Observation {
                movement: Movement::new("007", "000.OB", gross),
                years: 5,
            });
        }
        AllocationReversed => {
            let Some(OriginalEffect::Allocation(lot)) = original else {
                return Err(State("original allocation required"));
            };
            let vat = lot_slice(lot, gross)?;
            p.pair("62.02", "62.01", negative(gross)?);
            p.pair("76.АВ", "68.02", vat);
            p.register(EntryKind::TaxAdvance, "21", vat, false);
            p.change_lot(&lot.payment_ref, gross, vat);
        }
        ExposureOverRefund => p.pair("76.02", "62.02", gross),
        ExposureDiscrepancy => match state
            .discrepancy
            .ok_or(State("independent discrepancy evidence required"))?
        {
            EvidenceDirection::Shortage => p.pair("76.19", "62.01", gross),
            EvidenceDirection::Excess => p.pair("62.02", "76.19", gross),
        },
    }
    Ok(p)
}

/// Versioned reconciliation rule metadata, including explicit methodologist sign-off.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::finbridge) struct ReconciliationRuleVersion {
    /// Immutable rule version identifier recorded with the reconciliation result.
    pub version: String,
    /// True only after methodologist approves signs, closure order, and 62<->76 mapping.
    pub methodologist_approved: bool,
}

/// Account-62 side adjusted by an explained 62<->76 reclassification.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::finbridge) enum BalanceSide {
    /// Debit balance on 62.01 (open receivables).
    Receivables,
    /// Credit balance on 62.02 (unapplied cash).
    UnappliedCash,
}

/// Classification of an open exposure basis held on account 76.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::finbridge) enum ExposureKind {
    /// Excess capture reclassified from 62.02 to 76.09.
    OverCapture,
    /// Excess refund reclassified from 62.02 to 76.02.
    OverRefund,
    /// Receivable shortage reclassified from 62.01 to 76.19.
    DiscrepancyShortage,
    /// Excess cash discrepancy reclassified from 62.02 to 76.19.
    DiscrepancyExcess,
}

/// Single explained 62<->76 adjustment linking the raw GL balance to a comparable value.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::finbridge) struct ExplainedAdjustment {
    /// Source fact carrying the reclassification posting.
    pub source_fact_ref: String,
    /// Inclusive source stream cursor of the fact.
    pub cursor: i64,
    /// Debited account in the journal movement.
    pub debit_account: &'static str,
    /// Credited account in the journal movement.
    pub credit_account: &'static str,
    /// Which account-62 balance is adjusted.
    pub side: BalanceSide,
    /// Signed minor-unit adjustment added to the raw GL balance.
    pub amount: i64,
    /// Linked exposure classification on account 76.
    pub exposure_kind: ExposureKind,
}

/// Independently reconstructed open exposure item derived from local postings.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::finbridge) struct OpenExposureBasis {
    /// Source fact owning this open exposure item.
    pub source_fact_ref: String,
    /// Inclusive source stream cursor of the fact.
    pub cursor: i64,
    /// Exposure classification tied to the account-76 subaccount.
    pub kind: ExposureKind,
    /// Account-76 subaccount carrying the exposure.
    pub account: &'static str,
    /// Signed exposure amount in currency minor units.
    pub amount: i64,
}

/// Planned posting paired with its inclusive source stream cursor.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
pub(in crate::finbridge) struct RecordedPosting<'a> {
    /// Inclusive stream cursor of this posted fact.
    pub cursor: i64,
    /// Journal movements planned for the fact.
    pub plan: &'a PostingPlan,
}

/// Verification outcome for a three-way balance check.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::finbridge) enum ThreeWayStatus {
    /// Legacy two-sum receipt: third check is absent and cutover is prohibited.
    IncompleteTwoOfThree,
    /// Third total is present, but methodologist approval of the rule version is pending.
    UnverifiedRulePending,
    /// All three totals (and itemized bases when supplied) match under an approved rule.
    Verified,
    /// One or more totals or itemized exposure bases diverge.
    DriftDetected,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
impl ThreeWayStatus {
    /// True only when all three checks are complete, approved, and free of drift.
    pub(in crate::finbridge) fn cutover_allowed(self) -> bool {
        self == Self::Verified
    }
}

/// Local balance reconstruction from movements, allocations, corrections, and 62<->76 reclasses.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::finbridge) struct AccountBasisSummary {
    /// Owning tenant and organization.
    pub scope: AccountingScope,
    /// Inclusive cutoff cursor H.
    pub cutoff_cursor: i64,
    /// Reporting currency for all aggregated minor amounts.
    pub currency: aifina_core::CurrencyCode,
    /// Reconciliation rule version and methodologist approval flag.
    pub rule: ReconciliationRuleVersion,
    /// Raw GL debit balance on 62.01.
    pub gl_receivables: i64,
    /// Raw GL credit balance on 62.02.
    pub gl_unapplied_cash: i64,
    /// Total explained adjustments applied to raw 62.01.
    pub explained_receivables: i64,
    /// Total explained adjustments applied to raw 62.02.
    pub explained_unapplied_cash: i64,
    /// Comparable receivables balance (`gl_receivables + explained_receivables`).
    pub comparable_receivables: i64,
    /// Comparable unapplied cash balance (`gl_unapplied_cash + explained_unapplied_cash`).
    pub comparable_unapplied_cash: i64,
    /// Number of cash-account (`51` / `57.03`) movements included.
    pub cash_movement_count: usize,
    /// Net signed movement on cash accounts (`51` / `57.03`).
    pub net_cash_movement: i64,
    /// Sum of independently derived open exposure bases on account 76.
    pub open_exposures_total: i64,
    /// Individual explained 62<->76 reclassifications.
    pub adjustments: Vec<ExplainedAdjustment>,
    /// Individual open exposure bases derived locally.
    pub open_exposures: Vec<OpenExposureBasis>,
    /// Idempotent duplicate replays ignored by `source_fact_ref`.
    pub skipped_duplicates: usize,
    /// Foreign-currency movements excluded without mixing.
    pub excluded_foreign_currency: usize,
    /// Out-of-scope or post-cutoff postings excluded.
    pub excluded_outside_cutoff: usize,
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
impl AccountBasisSummary {
    /// Evaluate local completeness when a donor third total may be absent (legacy two-sum receipt).
    pub(in crate::finbridge) fn completeness_status(
        &self,
        donor_open_exposures: Option<aifina_core::WireMoney>,
    ) -> Result<ThreeWayStatus, ProjectionError> {
        let Some(donor) = donor_open_exposures else {
            return Ok(ThreeWayStatus::IncompleteTwoOfThree);
        };
        let donor_minor = donor.minor_in(self.currency)?;
        if self.open_exposures_total != donor_minor {
            return Ok(ThreeWayStatus::DriftDetected);
        }
        if !self.rule.methodologist_approved {
            return Ok(ThreeWayStatus::UnverifiedRulePending);
        }
        Ok(ThreeWayStatus::Verified)
    }
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
fn add_i128(total: &mut i128, delta: i128) -> Result<(), MoneyError> {
    *total = total.checked_add(delta).ok_or(MoneyError::Overflow)?;
    Ok(())
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
fn narrow_i64(value: i128) -> Result<i64, MoneyError> {
    i64::try_from(value).map_err(|_| MoneyError::Overflow)
}

#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
fn classify_reclass(
    debit: &str,
    credit: &str,
    amount: i64,
) -> Option<(BalanceSide, i128, ExposureKind, &'static str)> {
    let signed = i128::from(amount);
    match (debit, credit) {
        ("62.02", "76.09") => Some((
            BalanceSide::UnappliedCash,
            signed,
            ExposureKind::OverCapture,
            "76.09",
        )),
        ("76.02", "62.02") => Some((
            BalanceSide::UnappliedCash,
            -signed,
            ExposureKind::OverRefund,
            "76.02",
        )),
        ("76.19", "62.01") => Some((
            BalanceSide::Receivables,
            signed,
            ExposureKind::DiscrepancyShortage,
            "76.19",
        )),
        ("62.02", "76.19") => Some((
            BalanceSide::UnappliedCash,
            signed,
            ExposureKind::DiscrepancyExcess,
            "76.19",
        )),
        _ => None,
    }
}

/// Reconstruct raw GL 62.01/62.02 balances, explained 62<->76 adjustments, cash movements,
/// and independent local open exposure bases at inclusive cursor `cutoff_cursor`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
pub(in crate::finbridge) fn summarize_account_basis<'a>(
    scope: &AccountingScope,
    cutoff_cursor: i64,
    currency: aifina_core::CurrencyCode,
    rule: ReconciliationRuleVersion,
    postings: impl IntoIterator<Item = RecordedPosting<'a>>,
) -> Result<AccountBasisSummary, ProjectionError> {
    if cutoff_cursor < 0 {
        return Err(State("negative reconciliation watermark"));
    }
    if rule.version.trim().is_empty() {
        return Err(State("reconciliation rule version required"));
    }
    let mut seen: std::collections::BTreeMap<&str, &str> = std::collections::BTreeMap::new();
    let (mut gl_ar, mut gl_cash, mut exp_ar, mut exp_cash) = (0_i128, 0_i128, 0_i128, 0_i128);
    let (mut net_cash, mut exp_total) = (0_i128, 0_i128);
    let (mut cash_movement_count, mut skipped_duplicates) = (0_usize, 0_usize);
    let (mut excluded_foreign_currency, mut excluded_outside_cutoff) = (0_usize, 0_usize);
    let mut adjustments = Vec::new();
    let mut open_exposures = Vec::new();

    for entry in postings {
        let p = entry.plan;
        if &p.scope != scope || entry.cursor > cutoff_cursor {
            excluded_outside_cutoff += 1;
            continue;
        }
        if entry.cursor <= 0 {
            return Err(State("invalid source fact cursor"));
        }
        if let Some(prev_digest) = seen.get(p.source_fact_ref.as_str()) {
            if *prev_digest != p.economic_digest.as_str() {
                return Err(State("conflicting fact replay digest"));
            }
            skipped_duplicates += 1;
            continue;
        }
        seen.insert(p.source_fact_ref.as_str(), p.economic_digest.as_str());

        for m in &p.movements {
            if m.amount.currency != currency {
                excluded_foreign_currency += 1;
                continue;
            }
            let amt = i128::from(m.amount.minor);
            if m.debit == "62.01" {
                add_i128(&mut gl_ar, amt)?;
            }
            if m.credit == "62.01" {
                add_i128(&mut gl_ar, -amt)?;
            }
            if m.credit == "62.02" {
                add_i128(&mut gl_cash, amt)?;
            }
            if m.debit == "62.02" {
                add_i128(&mut gl_cash, -amt)?;
            }
            if matches!(m.debit, "51" | "57.03") {
                cash_movement_count += 1;
                add_i128(&mut net_cash, amt)?;
            }
            if matches!(m.credit, "51" | "57.03") {
                cash_movement_count += 1;
                add_i128(&mut net_cash, -amt)?;
            }
            if let Some((side, adj_i128, kind, account)) =
                classify_reclass(m.debit, m.credit, m.amount.minor)
            {
                let adj = narrow_i64(adj_i128)?;
                match side {
                    BalanceSide::Receivables => add_i128(&mut exp_ar, adj_i128)?,
                    BalanceSide::UnappliedCash => add_i128(&mut exp_cash, adj_i128)?,
                }
                add_i128(&mut exp_total, amt)?;
                adjustments.push(ExplainedAdjustment {
                    source_fact_ref: p.source_fact_ref.clone(),
                    cursor: entry.cursor,
                    debit_account: m.debit,
                    credit_account: m.credit,
                    side,
                    amount: adj,
                    exposure_kind: kind,
                });
                open_exposures.push(OpenExposureBasis {
                    source_fact_ref: p.source_fact_ref.clone(),
                    cursor: entry.cursor,
                    kind,
                    account,
                    amount: m.amount.minor,
                });
            }
        }
    }

    let comparable_ar = gl_ar.checked_add(exp_ar).ok_or(MoneyError::Overflow)?;
    let comparable_cash = gl_cash.checked_add(exp_cash).ok_or(MoneyError::Overflow)?;
    Ok(AccountBasisSummary {
        scope: scope.clone(),
        cutoff_cursor,
        currency,
        rule,
        gl_receivables: narrow_i64(gl_ar)?,
        gl_unapplied_cash: narrow_i64(gl_cash)?,
        explained_receivables: narrow_i64(exp_ar)?,
        explained_unapplied_cash: narrow_i64(exp_cash)?,
        comparable_receivables: narrow_i64(comparable_ar)?,
        comparable_unapplied_cash: narrow_i64(comparable_cash)?,
        cash_movement_count,
        net_cash_movement: narrow_i64(net_cash)?,
        open_exposures_total: narrow_i64(exp_total)?,
        adjustments,
        open_exposures,
        skipped_duplicates,
        excluded_foreign_currency,
        excluded_outside_cutoff,
    })
}

/// Source-reported open exposure item for itemized three-way reconciliation.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::finbridge) struct DonorExposureBasis {
    /// Source fact owning the open exposure item.
    pub source_fact_ref: String,
    /// Classification corresponding to the account-76 subaccount.
    pub kind: ExposureKind,
    /// Signed exposure amount reported by the source.
    pub amount: aifina_core::WireMoney,
}

/// Per-basis difference computed as `local - donor`.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::finbridge) struct ExposureBasisDiff {
    /// Source fact owning the mismatched exposure item.
    pub source_fact_ref: String,
    /// Exposure classification compared.
    pub kind: ExposureKind,
    /// Signed local exposure amount.
    pub local_amount: i64,
    /// Signed source exposure amount.
    pub donor_amount: i64,
    /// Signed difference (`local_amount - donor_amount`).
    pub delta: i64,
}

/// Independent three-way reconciliation result with local-minus-source deltas and item diffs.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::finbridge) struct ThreeWayReconciliation {
    /// Rule version and methodologist approval flag evaluated.
    pub rule: ReconciliationRuleVersion,
    /// Currency verified across all totals and items.
    pub currency: aifina_core::CurrencyCode,
    /// Inclusive cutoff cursor H.
    pub cutoff_cursor: i64,
    /// Comparable local receivables minus source open receivables.
    pub delta_receivables: i64,
    /// Comparable local unapplied cash minus source unapplied cash.
    pub delta_unapplied_cash: i64,
    /// Local open exposures total minus source open exposures total (`None` for legacy 2/3).
    pub delta_exposures: Option<i64>,
    /// True when itemized exposure bases were compared individually.
    pub itemized_checked: bool,
    /// Non-zero per-basis differences ordered by `(source_fact_ref, kind)`.
    pub exposure_diffs: Vec<ExposureBasisDiff>,
    /// Overall reconciliation status; only `Verified` allows cutover.
    pub status: ThreeWayStatus,
}

/// Legacy two-sum receipts cover only 62.01/62.02 and remain immutable as incomplete (2/3).
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
pub(in crate::finbridge) fn assess_legacy_receipt(
    _receipt: &super::reconciliation::Reconciliation,
) -> ThreeWayStatus {
    ThreeWayStatus::IncompleteTwoOfThree
}

/// Compare an independently built local summary against source totals and optional itemized bases.
/// Every delta uses `local - donor`; equality of the first two totals never authorizes cutover.
#[cfg_attr(
    not(test),
    expect(
        dead_code,
        reason = "wired to reconciliation adapters in follow-up cards"
    )
)]
pub(in crate::finbridge) fn compare_three_way(
    local: &AccountBasisSummary,
    donor_open_ar: aifina_core::WireMoney,
    donor_unapplied_cash: aifina_core::WireMoney,
    donor_open_exposures: Option<aifina_core::WireMoney>,
    donor_items: Option<&[DonorExposureBasis]>,
) -> Result<ThreeWayReconciliation, ProjectionError> {
    use std::collections::{BTreeMap, BTreeSet};

    let currency = local.currency;
    let delta_receivables = narrow_i64(
        i128::from(local.comparable_receivables) - i128::from(donor_open_ar.minor_in(currency)?),
    )?;
    let delta_unapplied_cash = narrow_i64(
        i128::from(local.comparable_unapplied_cash)
            - i128::from(donor_unapplied_cash.minor_in(currency)?),
    )?;
    let Some(donor_exp_wire) = donor_open_exposures else {
        if donor_items.is_some() {
            return Err(State(
                "donor aggregate exposure required with itemized list",
            ));
        }
        return Ok(ThreeWayReconciliation {
            rule: local.rule.clone(),
            currency,
            cutoff_cursor: local.cutoff_cursor,
            delta_receivables,
            delta_unapplied_cash,
            delta_exposures: None,
            itemized_checked: false,
            exposure_diffs: Vec::new(),
            status: ThreeWayStatus::IncompleteTwoOfThree,
        });
    };
    let donor_exp = donor_exp_wire.minor_in(currency)?;
    let delta_exp = narrow_i64(i128::from(local.open_exposures_total) - i128::from(donor_exp))?;

    let mut exposure_diffs = Vec::new();
    let itemized_checked = if let Some(items) = donor_items {
        let mut local_map: BTreeMap<(&str, ExposureKind), i128> = BTreeMap::new();
        for item in &local.open_exposures {
            let key = (item.source_fact_ref.as_str(), item.kind);
            if local_map.insert(key, i128::from(item.amount)).is_some() {
                return Err(State("duplicate local exposure basis key"));
            }
        }
        let mut donor_map: BTreeMap<(&str, ExposureKind), i128> = BTreeMap::new();
        let mut donor_sum = 0_i128;
        for item in items {
            let minor = item.amount.minor_in(currency)?;
            let key = (item.source_fact_ref.as_str(), item.kind);
            if donor_map.insert(key, i128::from(minor)).is_some() {
                return Err(State("duplicate donor exposure basis key"));
            }
            add_i128(&mut donor_sum, i128::from(minor))?;
        }
        if donor_sum != i128::from(donor_exp) {
            return Err(State("donor itemized exposures differ from aggregate"));
        }
        let keys: BTreeSet<_> = local_map.keys().chain(donor_map.keys()).copied().collect();
        for (fact_ref, kind) in keys {
            let local_val = local_map.get(&(fact_ref, kind)).copied().unwrap_or(0);
            let donor_val = donor_map.get(&(fact_ref, kind)).copied().unwrap_or(0);
            let diff = local_val
                .checked_sub(donor_val)
                .ok_or(MoneyError::Overflow)?;
            if diff != 0 {
                exposure_diffs.push(ExposureBasisDiff {
                    source_fact_ref: fact_ref.into(),
                    kind,
                    local_amount: narrow_i64(local_val)?,
                    donor_amount: narrow_i64(donor_val)?,
                    delta: narrow_i64(diff)?,
                });
            }
        }
        true
    } else {
        false
    };

    let status = if delta_receivables != 0
        || delta_unapplied_cash != 0
        || delta_exp != 0
        || !exposure_diffs.is_empty()
    {
        ThreeWayStatus::DriftDetected
    } else if !local.rule.methodologist_approved
        || (!itemized_checked && (donor_exp != 0 || !local.open_exposures.is_empty()))
    {
        ThreeWayStatus::UnverifiedRulePending
    } else {
        ThreeWayStatus::Verified
    };

    Ok(ThreeWayReconciliation {
        rule: local.rule.clone(),
        currency,
        cutoff_cursor: local.cutoff_cursor,
        delta_receivables,
        delta_unapplied_cash,
        delta_exposures: Some(delta_exp),
        itemized_checked,
        exposure_diffs,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{
        BusinessDate, CurrencyCode, DateRange, OrgId, PartyId, PrefixedUlid, RationalRate,
        RoundingMode, TenantId, WireMoney, jcs_sha256_hex,
    };
    use serde_json::json;
    use std::collections::BTreeMap;

    fn test_scope() -> AccountingScope {
        AccountingScope {
            tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        }
    }

    fn test_rule(approved: bool) -> ReconciliationRuleVersion {
        ReconciliationRuleVersion {
            version: "finbridge-basis-v1".into(),
            methodologist_approved: approved,
        }
    }

    fn rub(minor: i64) -> Money {
        Money::new(minor, CurrencyCode::RUB).unwrap()
    }

    fn plan_fixture(
        scope: &AccountingScope,
        fact_ref: &str,
        digest: &str,
        movements: Vec<(&'static str, &'static str, Money)>,
    ) -> PostingPlan {
        let day: BusinessDate = "2026-04-06".parse().unwrap();
        PostingPlan {
            scope: scope.clone(),
            source_fact_ref: fact_ref.into(),
            economic_digest: digest.into(),
            dimensions: PostingDimensions {
                buyer: PartyId::parse("pty_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                contract: None,
                legal_document: None,
            },
            vat_rule: VatRule {
                pinned: aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate {
                    rule_version_id: PrefixedUlid::parse("tax_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                    pack_sha256: jcs_sha256_hex(&json!("basis-pack")).unwrap(),
                    rule_snapshot_hash: jcs_sha256_hex(&json!("basis-rule")).unwrap(),
                    rate: RationalRate::new(22, 122).unwrap(),
                    rounding: RoundingMode::HalfUp,
                },
                hint_codes: vec!["VAT_22_122".into()],
            },
            target_period: Period {
                lock_epoch: 1,
                dates: DateRange::new("2026-04-01".parse().unwrap(), "2026-06-30".parse().unwrap())
                    .unwrap(),
                state: PeriodLockState::Open,
            },
            original_period: None,
            posting_date: day,
            movements: movements
                .into_iter()
                .map(|(d, c, a)| Movement::new(d, c, a))
                .collect(),
            vat_entry: None,
            lot: None,
            invoice_balance: None,
            income: None,
            schedule: Vec::new(),
            schedule_reduction: None,
            advance_vat_hints: BTreeMap::new(),
            settled_advances: Vec::new(),
            ukd_version: None,
            observation: None,
        }
    }

    fn planned_fact(
        scope: &AccountingScope,
        fact_type: &str,
        fact_ref: &str,
        minor: i64,
        currency: &str,
    ) -> PostingPlan {
        let amt = if currency == "RUB" {
            let whole = minor / 100;
            let frac = (minor % 100).abs();
            format!("{whole}.{frac:02}")
        } else {
            minor.to_string()
        };
        let extra = if fact_type == "invoice.issued" {
            r#","revenueRecognitionPolicy":"IMMEDIATE_ON_ISSUE""#
        } else if matches!(fact_type, "payment.captured" | "refund.succeeded") {
            r#","settlementChannel":"bank_wire""#
        } else {
            ""
        };
        let orig = if matches!(
            fact_type,
            "credit_note.issued" | "allocation.reversed" | "refund.succeeded"
        ) {
            format!(r#","originalFactRef":"{fact_ref}-orig""#)
        } else {
            String::new()
        };
        let wire: serde_json::Value = serde_json::from_str(&format!(
            r#"{{"schema":"billium.accounting.fact.v1","specRevision":"2026-10","cursorSeq":"1","sourceFactRef":"{fact_ref}","digest":"sha256:{d}","installationRef":"inst_cloud_ru1","environment":"prod","sellerRef":"seller_example_ooo","buyerPartyRef":"buyer_1","factType":"{fact_type}","aggregateRef":"agg-{fact_ref}","revision":1,"economicDate":"2026-04-06","occurredAt":"2026-04-06T10:00:00Z","money":{{"currency":"{currency}","amount":"{amt}"}},"taxContext":{{"taxabilityClass":"TAXABLE","priceIncludesVat":true,"vatRateCode":"VAT_22_122"}}{extra}{orig}}}"#,
            d = "a".repeat(64)
        ))
        .unwrap();
        let d: FactDetails = serde_json::from_value(wire).unwrap();
        let fact = ValidatedFact {
            external_system: "billium".into(),
            org_id: scope.org_id.clone(),
            details: d,
            economic_content_sha256: jcs_sha256_hex(&json!([fact_ref, fact_type, minor, currency]))
                .unwrap(),
            canonical_bytes: Vec::new(),
        };
        let rate = VatRule {
            pinned: aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate {
                rule_version_id: PrefixedUlid::parse("tax_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                pack_sha256: jcs_sha256_hex(&json!("basis-pack")).unwrap(),
                rule_snapshot_hash: jcs_sha256_hex(&json!("basis-rule")).unwrap(),
                rate: RationalRate::new(22, 122).unwrap(),
                rounding: RoundingMode::HalfUp,
            },
            hint_codes: vec!["VAT_22_122".into()],
        };
        let period = Period {
            lock_epoch: 1,
            dates: DateRange::new("2026-04-01".parse().unwrap(), "2026-06-30".parse().unwrap())
                .unwrap(),
            state: PeriodLockState::Open,
        };
        let curr: CurrencyCode = currency.parse().unwrap();
        let lot_amt = Money::new(100_000, curr).unwrap();
        let lot_vat = AccountPolicyValidator::allocate_monetary_share(
            lot_amt,
            rate.pinned.rate,
            rate.pinned.rounding,
        )
        .unwrap();
        let lot = LotBalance {
            payment_ref: format!("{fact_ref}-orig"),
            gross: lot_amt,
            vat: lot_vat,
            rule: rate.clone(),
        };
        let original = match fact_type {
            "credit_note.issued" => Some(OriginalEffect::Invoice {
                vat: rate.clone(),
                balance: InvoiceBalance {
                    invoice_ref: format!("{fact_ref}-orig"),
                    gross: lot_amt,
                    vat: lot_vat,
                },
                pending_recognition: None,
                period: period.clone(),
            }),
            "allocation.reversed" => Some(OriginalEffect::Allocation(lot.clone())),
            "refund.succeeded" => Some(OriginalEffect::Fact(FactType::PaymentCaptured)),
            _ => None,
        };
        let state = PostingState {
            dimensions: PostingDimensions {
                buyer: PartyId::parse("pty_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                contract: None,
                legal_document: None,
            },
            currency: curr,
            vat: rate.clone(),
            target_period: period,
            posting_date: "2026-04-06".parse().unwrap(),
            lot: Some(lot),
            bank_credit_date: Some("2026-04-06".parse().unwrap()),
            simplified_tax: false,
            individual_buyer: false,
            use_reserve: true,
            discrepancy: Some(EvidenceDirection::Shortage),
        };
        plan(
            &fact,
            scope,
            &state,
            original.as_ref(),
            &rate,
            BTreeMap::new(),
        )
        .unwrap()
    }

    #[test]
    fn invoice_and_advance_series_are_order_independent_without_extra_cash() {
        let scope = test_scope();
        let inv_series = [
            planned_fact(&scope, "invoice.issued", "inv-1", 10_000, "RUB"),
            planned_fact(&scope, "payment.captured", "inv-p1", 4_000, "RUB"),
            planned_fact(&scope, "allocation.applied", "inv-a1", 4_000, "RUB"),
            planned_fact(&scope, "payment.captured", "inv-p2", 3_000, "RUB"),
            planned_fact(&scope, "allocation.applied", "inv-a2", 3_000, "RUB"),
        ];
        let s1 = summarize_account_basis(
            &scope,
            5,
            CurrencyCode::RUB,
            test_rule(true),
            inv_series.iter().enumerate().map(|(i, p)| RecordedPosting {
                cursor: (i + 1) as i64,
                plan: p,
            }),
        )
        .unwrap();
        assert_eq!(
            (
                s1.gl_receivables,
                s1.gl_unapplied_cash,
                s1.open_exposures_total,
                s1.cash_movement_count,
                s1.net_cash_movement,
            ),
            (3_000, 0, 0, 2, 7_000)
        );

        let pay = planned_fact(&scope, "payment.captured", "adv-p1", 10_000, "RUB");
        let inv = planned_fact(&scope, "invoice.issued", "adv-i1", 2_500, "RUB");
        let alloc = planned_fact(&scope, "allocation.applied", "adv-a1", 2_500, "RUB");
        let rev = planned_fact(&scope, "allocation.reversed", "adv-r1", 2_500, "RUB");

        for pre_alloc in [[&pay, &inv], [&inv, &pay]] {
            let before = summarize_account_basis(
                &scope,
                2,
                CurrencyCode::RUB,
                test_rule(true),
                pre_alloc
                    .into_iter()
                    .enumerate()
                    .map(|(i, p)| RecordedPosting {
                        cursor: (i + 1) as i64,
                        plan: p,
                    }),
            )
            .unwrap();
            assert_eq!(
                (
                    before.gl_receivables,
                    before.gl_unapplied_cash,
                    before.cash_movement_count,
                    before.net_cash_movement,
                ),
                (2_500, 10_000, 1, 10_000)
            );
            let allocated = summarize_account_basis(
                &scope,
                3,
                CurrencyCode::RUB,
                test_rule(true),
                pre_alloc
                    .into_iter()
                    .chain([&alloc])
                    .enumerate()
                    .map(|(i, p)| RecordedPosting {
                        cursor: (i + 1) as i64,
                        plan: p,
                    }),
            )
            .unwrap();
            assert_eq!(
                (
                    allocated.gl_receivables,
                    allocated.gl_unapplied_cash,
                    allocated.cash_movement_count,
                    allocated.net_cash_movement,
                ),
                (0, 7_500, 1, 10_000)
            );
            let reversed = summarize_account_basis(
                &scope,
                4,
                CurrencyCode::RUB,
                test_rule(true),
                pre_alloc
                    .into_iter()
                    .chain([&alloc, &rev])
                    .enumerate()
                    .map(|(i, p)| RecordedPosting {
                        cursor: (i + 1) as i64,
                        plan: p,
                    }),
            )
            .unwrap();
            assert_eq!(
                (
                    reversed.gl_receivables,
                    reversed.gl_unapplied_cash,
                    reversed.open_exposures_total,
                    reversed.cash_movement_count,
                    reversed.net_cash_movement,
                ),
                (2_500, 10_000, 0, 1, 10_000)
            );
        }
    }

    #[test]
    fn correction_replay_writeoff_currency_and_i64_limits() {
        let scope = test_scope();
        let inv = planned_fact(&scope, "invoice.issued", "cor-i", 10_000, "RUB");
        let pay = planned_fact(&scope, "payment.captured", "cor-p", 10_000, "RUB");
        let alloc = planned_fact(&scope, "allocation.applied", "cor-a", 10_000, "RUB");
        let rev = planned_fact(&scope, "allocation.reversed", "cor-ar", 2_000, "RUB");
        let cn = planned_fact(&scope, "credit_note.issued", "cor-cn", 2_000, "RUB");
        let refund = planned_fact(&scope, "refund.succeeded", "cor-r", 2_000, "RUB");
        let usd = planned_fact(&scope, "payment.captured", "fx-usd", 999, "USD");
        let post_cutoff = planned_fact(&scope, "invoice.issued", "future", 5_000, "RUB");
        let other_org = AccountingScope {
            org_id: OrgId::parse("org_01ARZ3NDEKTSV4RRFFQ69G5FAW").unwrap(),
            ..scope.clone()
        };
        let foreign_org = planned_fact(&other_org, "payment.captured", "other-org", 7_777, "RUB");

        let s = summarize_account_basis(
            &scope,
            7,
            CurrencyCode::RUB,
            test_rule(true),
            [
                RecordedPosting {
                    cursor: 1,
                    plan: &inv,
                },
                RecordedPosting {
                    cursor: 2,
                    plan: &pay,
                },
                RecordedPosting {
                    cursor: 3,
                    plan: &alloc,
                },
                RecordedPosting {
                    cursor: 4,
                    plan: &rev,
                },
                RecordedPosting {
                    cursor: 5,
                    plan: &cn,
                },
                RecordedPosting {
                    cursor: 6,
                    plan: &refund,
                },
                // Duplicate refund replay is ignored idempotently.
                RecordedPosting {
                    cursor: 6,
                    plan: &refund,
                },
                RecordedPosting {
                    cursor: 7,
                    plan: &usd,
                },
                RecordedPosting {
                    cursor: 8,
                    plan: &post_cutoff,
                },
                RecordedPosting {
                    cursor: 7,
                    plan: &foreign_org,
                },
            ],
        )
        .unwrap();
        assert_eq!(
            (
                s.gl_receivables,
                s.gl_unapplied_cash,
                s.open_exposures_total,
                s.cash_movement_count,
                s.net_cash_movement,
                s.skipped_duplicates,
                s.excluded_outside_cutoff,
            ),
            (0, 0, 0, 2, 8_000, 1, 2)
        );
        assert!(s.excluded_foreign_currency > 0);

        // Conflicting digest under the same source_fact_ref is rejected.
        let tampered_refund = planned_fact(&scope, "refund.succeeded", "cor-r", 2_001, "RUB");
        assert!(matches!(
            summarize_account_basis(
                &scope,
                7,
                CurrencyCode::RUB,
                test_rule(true),
                [
                    RecordedPosting {
                        cursor: 6,
                        plan: &refund
                    },
                    RecordedPosting {
                        cursor: 6,
                        plan: &tampered_refund
                    },
                ],
            ),
            Err(ProjectionError::State("conflicting fact replay digest"))
        ));

        // Write-off reduces only receivables; cash remains 0 and off-balance 007 is excluded.
        let wo_inv = planned_fact(&scope, "invoice.issued", "wo-i", 1_000, "RUB");
        let wo = planned_fact(&scope, "write_off.recorded", "wo-1", 1_000, "RUB");
        let wo_sum = summarize_account_basis(
            &scope,
            2,
            CurrencyCode::RUB,
            test_rule(true),
            [
                RecordedPosting {
                    cursor: 1,
                    plan: &wo_inv,
                },
                RecordedPosting {
                    cursor: 2,
                    plan: &wo,
                },
            ],
        )
        .unwrap();
        assert_eq!(
            (
                wo_sum.gl_receivables,
                wo_sum.gl_unapplied_cash,
                wo_sum.open_exposures_total,
                wo_sum.cash_movement_count,
                wo_sum.net_cash_movement,
            ),
            (0, 0, 0, 0, 0)
        );

        // i64 overflow is rejected with real MAX_GL_MINOR postings, while cancelling i128 sums succeed.
        let ceil_amt = rub(aifina_core::MAX_GL_MINOR);
        let neg_ceil = rub(-aifina_core::MAX_GL_MINOR);
        let count = usize::try_from(i64::MAX / aifina_core::MAX_GL_MINOR).unwrap() + 1;
        let max_plans: Vec<PostingPlan> = (0..count)
            .map(|i| {
                plan_fixture(
                    &scope,
                    &format!("m-{i}"),
                    &format!("d-{i}"),
                    vec![("62.01", "90.01.1", ceil_amt)],
                )
            })
            .collect();
        assert!(matches!(
            summarize_account_basis(
                &scope,
                i64::try_from(count).unwrap(),
                CurrencyCode::RUB,
                test_rule(true),
                max_plans.iter().enumerate().map(|(i, p)| RecordedPosting {
                    cursor: i64::try_from(i + 1).unwrap(),
                    plan: p,
                }),
            ),
            Err(ProjectionError::Money(MoneyError::Overflow))
        ));
        let cancel = plan_fixture(
            &scope,
            "m-cancel",
            "d-cancel",
            vec![("62.01", "90.01.1", neg_ceil)],
        );
        let balanced = summarize_account_basis(
            &scope,
            i64::try_from(count + 1).unwrap(),
            CurrencyCode::RUB,
            test_rule(true),
            max_plans
                .iter()
                .chain([&cancel])
                .enumerate()
                .map(|(i, p)| RecordedPosting {
                    cursor: i64::try_from(i + 1).unwrap(),
                    plan: p,
                }),
        )
        .unwrap();
        assert_eq!(
            balanced.gl_receivables,
            aifina_core::MAX_GL_MINOR * (i64::try_from(count).unwrap() - 1)
        );

        // Mismatched currency in completeness check is rejected without mixing.
        assert!(matches!(
            balanced.completeness_status(Some(WireMoney::new(0, CurrencyCode::USD))),
            Err(ProjectionError::Money(MoneyError::CurrencyMismatch { .. }))
        ));
    }

    #[test]
    fn excess_reclass_separates_gl_adjustment_and_exposure_without_new_cash() {
        let scope = test_scope();
        let pay = planned_fact(&scope, "payment.captured", "exc-p", 10_000, "RUB");
        let over = planned_fact(&scope, "exposure.over_capture", "exc-o", 500, "RUB");

        let s = summarize_account_basis(
            &scope,
            2,
            CurrencyCode::RUB,
            test_rule(false),
            [
                RecordedPosting {
                    cursor: 1,
                    plan: &pay,
                },
                RecordedPosting {
                    cursor: 2,
                    plan: &over,
                },
            ],
        )
        .unwrap();
        assert_eq!(s.rule.version, "finbridge-basis-v1");
        assert_eq!(
            (
                s.gl_receivables,
                s.gl_unapplied_cash,
                s.explained_unapplied_cash,
                s.comparable_unapplied_cash,
                s.open_exposures_total,
                s.cash_movement_count,
                s.net_cash_movement,
            ),
            (0, 9_500, 500, 10_000, 500, 1, 10_000)
        );
        assert_eq!(s.adjustments.len(), 1);
        assert_eq!(
            (
                s.adjustments[0].debit_account,
                s.adjustments[0].credit_account,
                s.adjustments[0].side,
                s.adjustments[0].amount,
                s.adjustments[0].exposure_kind,
            ),
            (
                "62.02",
                "76.09",
                BalanceSide::UnappliedCash,
                500,
                ExposureKind::OverCapture
            )
        );
        assert_eq!(s.open_exposures.len(), 1);
        assert_eq!(
            (
                s.open_exposures[0].source_fact_ref.as_str(),
                s.open_exposures[0].account,
                s.open_exposures[0].kind,
                s.open_exposures[0].amount,
            ),
            ("exc-o", "76.09", ExposureKind::OverCapture, 500)
        );
        // Without methodologist approval, even matching totals stay unverified and block cutover.
        assert_eq!(
            s.completeness_status(Some(WireMoney::new(500, CurrencyCode::RUB)))
                .unwrap(),
            ThreeWayStatus::UnverifiedRulePending
        );
        assert!(!ThreeWayStatus::UnverifiedRulePending.cutover_allowed());
        // Missing third check reports incompleteness (legacy two-sum receipt).
        assert_eq!(
            s.completeness_status(None).unwrap(),
            ThreeWayStatus::IncompleteTwoOfThree
        );
        assert!(!ThreeWayStatus::IncompleteTwoOfThree.cutover_allowed());
    }

    fn donor_item(fact_ref: &str, kind: ExposureKind, minor: i64) -> DonorExposureBasis {
        DonorExposureBasis {
            source_fact_ref: fact_ref.into(),
            kind,
            amount: WireMoney::new(minor, CurrencyCode::RUB),
        }
    }

    #[test]
    fn independent_exposure_detects_minus_one_drift_and_keeps_legacy_receipt_untrusted() {
        let scope = test_scope();
        let pay = planned_fact(&scope, "payment.captured", "exc-p", 10_000, "RUB");
        // Local exposure is 499 while Billium reports 500; first two comparable totals match (0, 10_000).
        let over_499 = planned_fact(&scope, "exposure.over_capture", "exc-o", 499, "RUB");
        let local = summarize_account_basis(
            &scope,
            2,
            CurrencyCode::RUB,
            test_rule(true),
            [
                RecordedPosting {
                    cursor: 1,
                    plan: &pay,
                },
                RecordedPosting {
                    cursor: 2,
                    plan: &over_499,
                },
            ],
        )
        .unwrap();
        assert_eq!(
            (
                local.gl_unapplied_cash,
                local.explained_unapplied_cash,
                local.comparable_unapplied_cash,
                local.open_exposures_total,
                local.cash_movement_count,
            ),
            (9_501, 499, 10_000, 499, 1)
        );
        let donor_items = [donor_item("exc-o", ExposureKind::OverCapture, 500)];
        let report = compare_three_way(
            &local,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(10_000, CurrencyCode::RUB),
            Some(WireMoney::new(500, CurrencyCode::RUB)),
            Some(&donor_items),
        )
        .unwrap();
        assert_eq!(
            (
                report.delta_receivables,
                report.delta_unapplied_cash,
                report.delta_exposures,
                report.itemized_checked,
                report.status,
            ),
            (0, 0, Some(-1), true, ThreeWayStatus::DriftDetected)
        );
        assert!(!report.status.cutover_allowed());
        assert_eq!(
            report.exposure_diffs,
            [ExposureBasisDiff {
                source_fact_ref: "exc-o".into(),
                kind: ExposureKind::OverCapture,
                local_amount: 499,
                donor_amount: 500,
                delta: -1,
            }]
        );

        // Old two-sum receipt remains untouched (drift_detected=false) yet cannot authorize cutover.
        let legacy = super::super::reconciliation::reconcile(
            super::super::reconciliation::BalanceCheckpoint {
                scope: scope.clone(),
                cursor: 2,
                open_ar: WireMoney::new(0, CurrencyCode::RUB),
                unapplied_cash: WireMoney::new(10_000, CurrencyCode::RUB),
            },
            [
                super::super::reconciliation::BalanceRow {
                    scope: &scope,
                    origin: "finbridge",
                    cursor: 1,
                    currency: CurrencyCode::RUB,
                    effect: super::super::reconciliation::BalanceEffect::Cash(10_000),
                },
                super::super::reconciliation::BalanceRow {
                    scope: &scope,
                    origin: "finbridge",
                    cursor: 2,
                    currency: CurrencyCode::RUB,
                    effect: super::super::reconciliation::BalanceEffect::Cash(-499),
                },
                super::super::reconciliation::BalanceRow {
                    scope: &scope,
                    origin: "finbridge",
                    cursor: 2,
                    currency: CurrencyCode::RUB,
                    effect: super::super::reconciliation::BalanceEffect::OpenQuarantine {
                        ar: 0,
                        cash: 499,
                    },
                },
            ],
        )
        .unwrap();
        assert!(!legacy.drift_detected());
        assert_eq!(
            assess_legacy_receipt(&legacy),
            ThreeWayStatus::IncompleteTwoOfThree
        );
        assert!(!assess_legacy_receipt(&legacy).cutover_allowed());

        // Missing third total on the new comparator also reports IncompleteTwoOfThree.
        let no_third = compare_three_way(
            &local,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(10_000, CurrencyCode::RUB),
            None,
            None,
        )
        .unwrap();
        assert_eq!(no_third.delta_exposures, None);
        assert_eq!(no_third.status, ThreeWayStatus::IncompleteTwoOfThree);
        assert!(!no_third.status.cutover_allowed());

        // Unapproved rule version stays UnverifiedRulePending even when all three totals and items match.
        let over_500 = planned_fact(&scope, "exposure.over_capture", "exc-o", 500, "RUB");
        let unapproved = summarize_account_basis(
            &scope,
            2,
            CurrencyCode::RUB,
            test_rule(false),
            [
                RecordedPosting {
                    cursor: 1,
                    plan: &pay,
                },
                RecordedPosting {
                    cursor: 2,
                    plan: &over_500,
                },
            ],
        )
        .unwrap();
        let pending = compare_three_way(
            &unapproved,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(10_000, CurrencyCode::RUB),
            Some(WireMoney::new(500, CurrencyCode::RUB)),
            Some(&donor_items),
        )
        .unwrap();
        assert_eq!(pending.delta_exposures, Some(0));
        assert!(pending.exposure_diffs.is_empty());
        assert_eq!(pending.status, ThreeWayStatus::UnverifiedRulePending);
        assert!(!pending.status.cutover_allowed());

        // Approved rule with aggregate-only match still requires itemized verification when non-zero.
        let approved = summarize_account_basis(
            &scope,
            2,
            CurrencyCode::RUB,
            test_rule(true),
            [
                RecordedPosting {
                    cursor: 1,
                    plan: &pay,
                },
                RecordedPosting {
                    cursor: 2,
                    plan: &over_500,
                },
            ],
        )
        .unwrap();
        let agg_only = compare_three_way(
            &approved,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(10_000, CurrencyCode::RUB),
            Some(WireMoney::new(500, CurrencyCode::RUB)),
            None,
        )
        .unwrap();
        assert!(!agg_only.itemized_checked);
        assert_eq!(agg_only.status, ThreeWayStatus::UnverifiedRulePending);
        assert!(!agg_only.status.cutover_allowed());

        let verified = compare_three_way(
            &approved,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(10_000, CurrencyCode::RUB),
            Some(WireMoney::new(500, CurrencyCode::RUB)),
            Some(&donor_items),
        )
        .unwrap();
        assert_eq!(verified.status, ThreeWayStatus::Verified);
        assert!(verified.status.cutover_allowed());
    }

    #[test]
    fn offsetting_disputes_report_plus_one_and_minus_one_and_stop_cutover() {
        let scope = test_scope();
        let over_refund = planned_fact(&scope, "exposure.over_refund", "disp-r", 201, "RUB");
        let discrepancy = planned_fact(&scope, "exposure.discrepancy", "disp-d", 299, "RUB");
        let local = summarize_account_basis(
            &scope,
            2,
            CurrencyCode::RUB,
            test_rule(true),
            [
                RecordedPosting {
                    cursor: 1,
                    plan: &over_refund,
                },
                RecordedPosting {
                    cursor: 2,
                    plan: &discrepancy,
                },
            ],
        )
        .unwrap();
        assert_eq!(
            (
                local.comparable_receivables,
                local.comparable_unapplied_cash,
                local.open_exposures_total,
                local.cash_movement_count,
            ),
            (0, 0, 500, 0)
        );
        let donor_items = [
            donor_item("disp-r", ExposureKind::OverRefund, 200),
            donor_item("disp-d", ExposureKind::DiscrepancyShortage, 300),
        ];
        let report = compare_three_way(
            &local,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(0, CurrencyCode::RUB),
            Some(WireMoney::new(500, CurrencyCode::RUB)),
            Some(&donor_items),
        )
        .unwrap();
        assert_eq!(
            (
                report.delta_receivables,
                report.delta_unapplied_cash,
                report.delta_exposures,
                report.status,
            ),
            (0, 0, Some(0), ThreeWayStatus::DriftDetected)
        );
        assert!(!report.status.cutover_allowed());
        assert_eq!(
            report.exposure_diffs,
            [
                ExposureBasisDiff {
                    source_fact_ref: "disp-d".into(),
                    kind: ExposureKind::DiscrepancyShortage,
                    local_amount: 299,
                    donor_amount: 300,
                    delta: -1,
                },
                ExposureBasisDiff {
                    source_fact_ref: "disp-r".into(),
                    kind: ExposureKind::OverRefund,
                    local_amount: 201,
                    donor_amount: 200,
                    delta: 1,
                },
            ]
        );

        // Kind mismatch and missing/extra basis also trigger drift even at equal aggregate total.
        let wrong_kind = [
            donor_item("disp-r", ExposureKind::OverCapture, 201),
            donor_item("disp-d", ExposureKind::DiscrepancyShortage, 299),
        ];
        let kind_report = compare_three_way(
            &local,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(0, CurrencyCode::RUB),
            Some(WireMoney::new(500, CurrencyCode::RUB)),
            Some(&wrong_kind),
        )
        .unwrap();
        assert_eq!(kind_report.delta_exposures, Some(0));
        assert_eq!(kind_report.exposure_diffs.len(), 2);
        assert_eq!(kind_report.status, ThreeWayStatus::DriftDetected);
        assert!(!kind_report.status.cutover_allowed());

        // Sign flip is detected with exact local - donor delta.
        let flipped = [
            donor_item("disp-r", ExposureKind::OverRefund, -201),
            donor_item("disp-d", ExposureKind::DiscrepancyShortage, 299),
        ];
        let sign_report = compare_three_way(
            &local,
            WireMoney::new(0, CurrencyCode::RUB),
            WireMoney::new(0, CurrencyCode::RUB),
            Some(WireMoney::new(98, CurrencyCode::RUB)),
            Some(&flipped),
        )
        .unwrap();
        assert_eq!(sign_report.exposure_diffs.len(), 1);
        assert_eq!(sign_report.exposure_diffs[0].delta, 402);

        // Inconsistent donor aggregate vs itemized sum, duplicate key, and foreign currency fail closed.
        assert!(matches!(
            compare_three_way(
                &local,
                WireMoney::new(0, CurrencyCode::RUB),
                WireMoney::new(0, CurrencyCode::RUB),
                Some(WireMoney::new(501, CurrencyCode::RUB)),
                Some(&donor_items),
            ),
            Err(ProjectionError::State(
                "donor itemized exposures differ from aggregate"
            ))
        ));
        let dup_donor = [
            donor_item("disp-r", ExposureKind::OverRefund, 250),
            donor_item("disp-r", ExposureKind::OverRefund, 250),
        ];
        assert!(matches!(
            compare_three_way(
                &local,
                WireMoney::new(0, CurrencyCode::RUB),
                WireMoney::new(0, CurrencyCode::RUB),
                Some(WireMoney::new(500, CurrencyCode::RUB)),
                Some(&dup_donor),
            ),
            Err(ProjectionError::State("duplicate donor exposure basis key"))
        ));
        let fx_item = [DonorExposureBasis {
            source_fact_ref: "disp-r".into(),
            kind: ExposureKind::OverRefund,
            amount: WireMoney::new(500, CurrencyCode::USD),
        }];
        assert!(matches!(
            compare_three_way(
                &local,
                WireMoney::new(0, CurrencyCode::RUB),
                WireMoney::new(0, CurrencyCode::RUB),
                Some(WireMoney::new(500, CurrencyCode::RUB)),
                Some(&fx_item),
            ),
            Err(ProjectionError::Money(MoneyError::CurrencyMismatch { .. }))
        ));
    }
}
