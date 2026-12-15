//! Lifecycle of one payment request and its matching budget reservation.
use std::collections::BTreeMap;

use aifina_authz::adaptive_sod::{
    AdaptiveSodEngine, BreakGlassInput, SodAuditSink, SodExecutionContext, SodGovernanceMode,
};
use aifina_core::{
    ActorId, BusinessDate, Money, OrgId, PartyId, PaymentId, PrefixedUlid, ProblemDetails,
    jcs_sha256_hex,
};
use aifina_ports::{BankStatementEntryStatus, ValidatedPaymentOrder58n};
use serde::{Deserialize, Serialize};

use crate::bdds_guard::{BddsBudgetGuard, Reservation, invalid};
use crate::dedup::StatementRow;
use crate::payment_calendar::{CalendarCell, CalendarMovement};
use crate::payments::{commands::preflight_draft, payee_preflight::PayeePreflight};

/// Immutable facts used to reserve, approve and reconcile a payment.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PaymentRequestDraft {
    /// Tenant paying the obligation.
    pub org_id: OrgId,
    /// Stable request key.
    pub id: PaymentId,
    /// Budget line to reserve.
    pub limit_id: PrefixedUlid,
    /// Physical initiator, resolved before command execution.
    pub initiator: ActorId,
    /// Account on which settled debits must appear.
    pub payer_account_id: PrefixedUlid,
    /// Registered beneficiary.
    pub payee_id: PartyId,
    /// Beneficiary bank account, also the SOD-01 latch key.
    pub payee_account: String,
    /// Appropriation supporting an earmarked debit, when applicable.
    pub earmarked_contract: Option<PrefixedUlid>,
    /// Requested value date.
    pub planned_day: BusinessDate,
    /// Bank field 21 priority.
    pub statutory_priority_21: u8,
    /// Internal priority within the statutory tier.
    pub priority_bucket: u8,
    /// Payment commitment in minor units.
    pub amount: Money,
}

/// States persisted in trs_payment_request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PaymentRequestState {
    /// Awaiting admission.
    Draft,
    /// Independent confirmation of changed bank details is pending.
    BecHold,
    /// Blocked by the budget limit.
    EscalatedCfo,
    /// Budget reserved in full.
    ApprovedInCalendar,
    /// Some reserved cash has settled.
    PartiallyPaid,
    /// The entire commitment has settled.
    Paid,
    /// Remaining commitment released.
    Cancelled,
}

/// Request and accumulated settlement evidence. Persist alongside the budget in one transaction.
#[derive(Clone, Debug)]
pub struct PaymentRequestService {
    draft: PaymentRequestDraft,
    state: PaymentRequestState,
    paid: Money,
    settled_rows: BTreeMap<PrefixedUlid, Money>,
}

impl PaymentRequestService {
    /// Admit a submitted draft for its authenticated organization and physical principal.
    pub fn new(
        draft: PaymentRequestDraft,
        org: &OrgId,
        principal: &ActorId,
        bec_quarantine_hold: bool,
    ) -> Result<Self, ProblemDetails> {
        if &draft.org_id != org || &draft.initiator != principal {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Payment initiator or tenant does not match the authenticated command",
            ));
        }
        let state = if bec_quarantine_hold {
            PaymentRequestState::BecHold
        } else {
            PaymentRequestState::Draft
        };
        Self::restore(draft, state, BTreeMap::new())
    }

    /// Restore a committed request from its immutable draft, state and matched statement amounts.
    pub fn restore(
        draft: PaymentRequestDraft,
        state: PaymentRequestState,
        settled_rows: BTreeMap<PrefixedUlid, Money>,
    ) -> Result<Self, ProblemDetails> {
        if !(1..=5).contains(&draft.statutory_priority_21)
            || draft.amount.minor <= 0
            || draft.payee_account.trim().is_empty()
        {
            return Err(invalid(
                "Expected a positive amount and a beneficiary account",
            ));
        }
        Money::new(draft.amount.minor, draft.amount.currency).map_err(invalid)?;
        let mut paid = Money::zero(draft.amount.currency);
        for amount in settled_rows.values() {
            if amount.minor <= 0 {
                return Err(invalid("Invalid settled debit"));
            }
            paid = paid.checked_add(*amount).map_err(invalid)?;
        }
        let total = draft.amount.minor;
        let valid = match state {
            PaymentRequestState::PartiallyPaid => paid.minor > 0 && paid.minor < total,
            PaymentRequestState::Paid => paid.minor == total,
            PaymentRequestState::Cancelled => paid.minor < total,
            _ => paid.minor == 0,
        };
        if !valid {
            return Err(invalid("Settlement history contradicts payment state"));
        }
        Ok(Self {
            draft,
            state,
            paid,
            settled_rows,
        })
    }

    /// Matched statement amounts to persist alongside the lifecycle transition.
    pub fn settled_rows(&self) -> &BTreeMap<PrefixedUlid, Money> {
        &self.settled_rows
    }

    /// Payment details bound to this lifecycle.
    pub fn draft(&self) -> &PaymentRequestDraft {
        &self.draft
    }
    /// Current lifecycle state.
    pub fn state(&self) -> PaymentRequestState {
        self.state
    }
    /// Sum of matched, settled debits.
    pub fn paid(&self) -> Money {
        self.paid
    }

    /// Project the outstanding approved commitment as a signed calendar outflow.
    pub fn calendar_outflow(
        &self,
    ) -> Result<Option<(CalendarCell, CalendarMovement)>, ProblemDetails> {
        if !matches!(
            self.state,
            PaymentRequestState::ApprovedInCalendar | PaymentRequestState::PartiallyPaid
        ) {
            return Ok(None);
        }
        let d = &self.draft;
        Ok(Some((
            CalendarCell {
                day: d.planned_day,
                org_id: d.org_id.clone(),
                bnk_account_id: d.payer_account_id.clone(),
            },
            CalendarMovement {
                id: d.id.clone().into(),
                statutory_priority_21: d.statutory_priority_21,
                priority_bucket: d.priority_bucket,
                cash: self.paid.checked_sub(d.amount).map_err(invalid)?,
                earmarked_contract: d.earmarked_contract.clone(),
            },
        )))
    }

    /// Refresh the BEC hold from the registered beneficiary and bank evidence before approval.
    pub fn preflight(
        &mut self,
        order: &ValidatedPaymentOrder58n,
        evidence: &impl PayeePreflight,
    ) -> Result<(), ProblemDetails> {
        if !matches!(
            self.state,
            PaymentRequestState::Draft
                | PaymentRequestState::BecHold
                | PaymentRequestState::EscalatedCfo
        ) || order.payee_account20 != self.draft.payee_account
            || order.amount != self.draft.amount
        {
            return Err(invalid("Order does not match the pending payment"));
        }
        match preflight_draft(&self.draft.org_id, &self.draft.payee_id, order, evidence) {
            Ok(_) => {
                if self.state == PaymentRequestState::BecHold {
                    self.state = PaymentRequestState::Draft;
                }
                Ok(())
            }
            Err(err) => {
                if aifina_core::is_problem_code(&err.code, "aifina.bank.bec_account_quarantined") {
                    self.state = PaymentRequestState::BecHold;
                }
                Err(err)
            }
        }
    }

    fn check_line(&self, line: &BddsBudgetGuard) -> Result<(), ProblemDetails> {
        if line.org_id != self.draft.org_id || line.id != self.draft.limit_id {
            return Err(invalid("Budget line does not belong to this request"));
        }
        Ok(())
    }

    /// Evaluate physical-principal SoD, then reserve the requested cash.
    /// The trusted context can carry a goods receiver as the prior principal for SOD-06.
    pub fn approve(
        &mut self,
        line: &mut BddsBudgetGuard,
        engine: &mut AdaptiveSodEngine,
        ctx: &SodExecutionContext,
        break_glass: Option<&BreakGlassInput<'_>>,
        audit: &mut impl SodAuditSink,
    ) -> Result<Reservation, ProblemDetails> {
        let d = &self.draft;
        if ctx.org_id != d.org_id
            || ctx.resource_id != d.id.as_str()
            || ctx.resource_type != "trs_payment_request"
            || ctx.ability_key != "treasury.payment_request.approve"
            || ActorId::parse(&ctx.principal_id).is_err()
            || break_glass.is_some_and(|bg| {
                bg.actor_user_id.as_str() != ctx.principal_id || bg.now_secs != ctx.now_secs
            })
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.sod_conflict",
                "Approval context does not match the request or principal",
            ));
        }
        if let Some(evidence) = break_glass.and_then(|bg| bg.trusted_evidence)
            && evidence.payment_scope.is_some()
        {
            evidence.verify_payment_scope(&d.org_id, d.id.as_str())?;
        }
        if self.state == PaymentRequestState::BecHold {
            return Err(aifina_core::problem_from_code(
                "aifina.bank.bec_account_quarantined",
                "Beneficiary awaiting independent verification",
            ));
        }
        if !matches!(
            self.state,
            PaymentRequestState::Draft | PaymentRequestState::EscalatedCfo
        ) {
            return Err(invalid("Payment is no longer pending approval"));
        }
        let mut check = ctx.clone();
        check.amount_minor = Some(d.amount.minor);
        check.bank_account_key = Some(d.payee_account.clone());
        check.requires_dual_control = false;
        check.prior_step_ability = Some("treasury.payment_request.create".into());
        check.prior_step_principal_id = Some(d.initiator.to_string());
        let outcome = engine.evaluate_and_record(&check, break_glass, audit)?;
        // SOD-01 has already inspected the beneficiary latch. Evaluate the independent receipt step.
        if outcome.bec_alert && break_glass.is_none() {
            check.bank_account_key = None;
        }
        if matches!(
            ctx.prior_step_ability.as_deref(),
            Some("doc.primary.post_incoming" | "inventory.movement.post")
        ) {
            check
                .prior_step_principal_id
                .clone_from(&ctx.prior_step_principal_id);
            check.prior_step_ability.clone_from(&ctx.prior_step_ability);
            engine.evaluate_and_record(&check, break_glass, audit)?;
        }
        self.check_line(line)?;
        let mut candidate = line.clone();
        let reservation = candidate.reserve(d.amount)?;
        if reservation != Reservation::EscalatedCfo
            && ctx.requires_dual_control
            && ctx.mode != Some(SodGovernanceMode::SoloFasttrack)
            && outcome.audit_action.as_deref() != Some("authz.sod.owner_break_glass")
        {
            check.prior_step_principal_id = None;
            check.requires_dual_control = true;
            check.bank_account_key = Some(d.payee_account.clone());
            check.operation_digest = Some(jcs_sha256_hex(d).map_err(invalid)?);
            engine.evaluate_and_record(&check, break_glass, audit)?;
        }
        self.state = if reservation == Reservation::EscalatedCfo {
            PaymentRequestState::EscalatedCfo
        } else {
            PaymentRequestState::ApprovedInCalendar
        };
        *line = candidate;
        Ok(reservation)
    }

    /// Apply a statement row matched to this request by the reconciliation adapter.
    /// Replayed settled rows and pending bank holds leave the counters untouched.
    pub fn settle(
        &mut self,
        line: &mut BddsBudgetGuard,
        row: &StatementRow,
    ) -> Result<(), ProblemDetails> {
        self.check_line(line)?;
        if row.scope.org != self.draft.org_id
            || row.scope.account != self.draft.payer_account_id
            || row.entry.is_credit
        {
            return Err(invalid("Expected a matched debit on the request account"));
        }
        if row.entry.status != BankStatementEntryStatus::PostedSettled {
            return Ok(());
        }
        if let Some(prior) = self.settled_rows.get(&row.id) {
            return if *prior == row.entry.amount {
                Ok(())
            } else {
                Err(invalid(
                    "Conflicting settled amount for the same statement row",
                ))
            };
        }
        if !matches!(
            self.state,
            PaymentRequestState::ApprovedInCalendar | PaymentRequestState::PartiallyPaid
        ) {
            return Err(invalid("Payment has no outstanding reservation"));
        }
        let paid = self.paid.checked_add(row.entry.amount).map_err(invalid)?;
        if paid.minor > self.draft.amount.minor {
            return Err(invalid("Settlement exceeds the request"));
        }
        line.consume(row.entry.amount)?;
        self.paid = paid;
        self.settled_rows.insert(row.id.clone(), row.entry.amount);
        self.state = if paid == self.draft.amount {
            PaymentRequestState::Paid
        } else {
            PaymentRequestState::PartiallyPaid
        };
        Ok(())
    }

    /// Cancel and release only the outstanding portion.
    pub fn cancel(&mut self, line: &mut BddsBudgetGuard) -> Result<(), ProblemDetails> {
        self.check_line(line)?;
        match self.state {
            PaymentRequestState::ApprovedInCalendar | PaymentRequestState::PartiallyPaid => {
                line.release(self.draft.amount.checked_sub(self.paid).map_err(invalid)?)?
            }
            PaymentRequestState::Paid => return Err(invalid("Payment is already settled")),
            _ => {}
        }
        self.state = PaymentRequestState::Cancelled;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
