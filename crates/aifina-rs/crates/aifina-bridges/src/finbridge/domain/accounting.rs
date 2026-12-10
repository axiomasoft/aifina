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
