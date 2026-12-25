//! Typed command payloads and local effects for the treasury CommandBus handlers.
use std::collections::BTreeSet;

use aifina_authz::adaptive_sod::{
    AdaptiveSodEngine, BatchSignItem, SodAuditSink, SodExecutionContext,
};
use aifina_core::{ActorId, Money, OrgId, PaymentId, PrefixedUlid, ProblemDetails};
use aifina_ports::CommandEnvelope;
use serde::{Deserialize, Serialize};

use crate::{
    bdds_guard::invalid,
    payment_request::{PaymentRequestDraft, PaymentRequestService, PaymentRequestState},
};

/// Request unsigned orders for an explicit list of payments.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BatchBuildPaymentOrdersCommand {
    /// Ordered request keys loaded by the handler in its tenant transaction.
    pub request_ids: Vec<PaymentId>,
}

/// Treasury operations carried by the existing command port.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum TreasuryCommand {
    /// Persist the initialized payment request.
    Create(PaymentRequestDraft),
    /// Run budget and SoD admission.
    Approve {
        /// Scoped request ID.
        id: PaymentId,
    },
    /// Release the remaining commitment (or reject an escalated request with a reason).
    Cancel {
        /// Scoped request ID.
        id: PaymentId,
        /// Optional rejection reason recorded in audit log and receipt.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    /// Apply confirmed statement feedback.
    Settle {
        /// Matched request.
        id: PaymentId,
        /// Deduplicated bank movement.
        statement_id: PrefixedUlid,
    },
    /// Build unsigned orders for the selected payments.
    BatchBuildPaymentOrders(BatchBuildPaymentOrdersCommand),
}

impl TreasuryCommand {
    /// Address a production handler with the caller's stable idempotency key.
    pub fn envelope(&self, key: &PrefixedUlid) -> Result<CommandEnvelope, serde_json::Error> {
        let command_key = match self {
            Self::Create(_) => "treasury.payment_request.create",
            Self::Approve { .. } => "treasury.payment_request.approve",
            Self::Cancel { .. } => "treasury.payment_request.cancel",
            Self::Settle { .. } => "treasury.payment_request.settle",
            Self::BatchBuildPaymentOrders(_) => "treasury.batch_build_payment_orders",
        };
        Ok(CommandEnvelope {
            command_key: command_key.into(),
            idempotency_key: key.to_string(),
            payload: serde_json::to_value(self)?,
        })
    }
}

/// Request and facts resolved by the handler independently of the submitted batch.
pub struct BatchCandidate<'a> {
    /// Stored request and payment lifecycle.
    pub request: &'a PaymentRequestService,
    /// Registered INN of the paying organization.
    pub payer_inn: &'a str,
    /// Live beneficiary quarantine flag resolved before building drafts.
    pub bec_quarantine_hold: bool,
    /// Physical payroll preparer if the request originates in payroll.
    pub payroll_preparer: Option<&'a ActorId>,
}

/// Effect to build a local unsigned order after all admission checks succeed.
#[derive(Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftOrderEffect {
    /// Paying legal entity.
    pub org_id: OrgId,
    /// Approved source request.
    pub request_id: PaymentId,
    /// Remaining outstanding amount.
    pub amount: Money,
}

impl BatchBuildPaymentOrdersCommand {
    /// Admit the whole batch or return no effects. SOD-08 applies in both modes.
    pub fn build(
        &self,
        candidates: &[BatchCandidate<'_>],
        engine: &mut AdaptiveSodEngine,
        ctx: &SodExecutionContext,
        audit: &mut impl SodAuditSink,
    ) -> Result<Vec<DraftOrderEffect>, ProblemDetails> {
        if ctx.ability_key != "treasury.batch_build_payment_orders"
            || ActorId::parse(&ctx.principal_id).is_err()
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "Authenticated batch principal and ability required",
            ));
        }
        if self.request_ids.is_empty() || self.request_ids.len() != candidates.len() {
            return Err(invalid("Expected one resolved payment for each batch item"));
        }
        let mut check = ctx.clone();
        check.batch_sign_items = candidates
            .iter()
            .map(|c| BatchSignItem {
                inn: c.payer_inn.into(),
                org_id: Some(c.request.draft().org_id.clone()),
            })
            .collect();
        if candidates
            .iter()
            .any(|c| c.request.draft().org_id != ctx.org_id)
        {
            return Err(aifina_core::problem_from_code(
                "aifina.auth.tax_hygiene_cross_inn_ban",
                "Batch exceeds the authenticated organization",
            ));
        }
        check.ability_key = "sod.tax_hygiene.no_batch_cross_inn_sign".into();
        check.requires_dual_control = false;
        engine.evaluate_and_record(&check, None, audit)?;
        check.batch_sign_items.clear();
        let mut seen = BTreeSet::new();
        let mut effects = Vec::with_capacity(candidates.len());
        for (id, c) in self.request_ids.iter().zip(candidates) {
            let d = c.request.draft();
            if id != &d.id || !seen.insert(id) || c.payer_inn.trim().is_empty() {
                return Err(invalid("Missing, duplicate or mismatched batch identity"));
            }
            if c.bec_quarantine_hold || c.request.state() == PaymentRequestState::BecHold {
                return Err(aifina_core::problem_from_code(
                    "aifina.bank.bec_account_quarantined",
                    "Batch contains a quarantined payment",
                ));
            }
            if !matches!(
                c.request.state(),
                PaymentRequestState::ApprovedInCalendar | PaymentRequestState::PartiallyPaid
            ) {
                return Err(invalid("Batch requires approved outstanding requests"));
            }
            if let Some(preparer) = c.payroll_preparer {
                check.resource_type = "trs_payment_request".into();
                check.resource_id = id.to_string();
                check.ability_key = "bank.draft.push_signed".into();
                check.prior_step_ability = Some("payroll.run.calculate".into());
                check.prior_step_principal_id = Some(preparer.to_string());
                engine.evaluate_and_record(&check, None, audit)?;
            }
            effects.push(DraftOrderEffect {
                org_id: d.org_id.clone(),
                request_id: id.clone(),
                amount: d.amount.checked_sub(c.request.paid()).map_err(invalid)?,
            });
        }
        Ok(effects)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bdds_guard::{BddsBudgetGuard, LimitPolicy, Reservation},
        dedup::{StatementDedupEngine, StatementScope},
    };
    use aifina_authz::adaptive_sod::{InMemorySodAuditSink, SodGovernanceMode};
    use aifina_core::{BusinessDate, CurrencyCode, PartyId};
    use aifina_ports::{BankStatementEntryStatus, RawBankStatementEntry};

    #[test]
    fn treasury_request_smoke_fsm_and_sod() -> Result<(), Box<dyn std::error::Error>> {
        let cash = |n| Money::new(n, CurrencyCode::EUR);
        let org = OrgId::from_parts(1, 0, 1);
        let maker = ActorId::from_parts(1, 0, 1);
        let checker = ActorId::from_parts(1, 0, 2);
        let id = PaymentId::from_parts(1, 0, 1);
        let account = PrefixedUlid::from_parts("bnk", 1, 0, 1)?;
        let limit_id = PrefixedUlid::from_parts("lim", 1, 0, 1)?;
        let day = BusinessDate::new(2026, 12, 8)?;
        let draft = PaymentRequestDraft {
            org_id: org.clone(),
            id: id.clone(),
            initiator: maker.clone(),
            payer_account_id: account.clone(),
            limit_id: limit_id.clone(),
            payee_id: PartyId::from_parts(1, 0, 1),
            payee_account: "12345678901234567890".into(),
            earmarked_contract: None,
            planned_day: day,
            statutory_priority_21: 5,
            priority_bucket: 1,
            amount: cash(1250)?,
        };
        let mut budget = BddsBudgetGuard::new(
            org.clone(),
            limit_id.clone(),
            cash(1200)?,
            cash(20)?,
            cash(30)?,
            LimitPolicy::Signal,
        )?;
        let mut req = PaymentRequestService::new(draft.clone(), &org, &maker, false)?;
        let mut ctx = SodExecutionContext::new(
            org.clone(),
            maker.to_string(),
            "treasury.payment_request.approve",
            "trs_payment_request",
            id.to_string(),
            42,
        );
        ctx.requires_dual_control = true;
        let mut engine = AdaptiveSodEngine::default();
        let mut audit = InMemorySodAuditSink::default();
        let mut held = PaymentRequestService::new(draft.clone(), &org, &maker, true)?;
        let mut denied = |request: &mut PaymentRequestService,
                          engine: &mut AdaptiveSodEngine,
                          ctx: &SodExecutionContext| {
            request
                .approve(&mut budget, engine, ctx, None, &mut audit)
                .err()
                .map(|e| e.status)
        };
        assert_eq!(held.state(), PaymentRequestState::BecHold);
        assert_eq!(denied(&mut held, &mut engine, &ctx), Some(409));
        assert_eq!(req.state(), PaymentRequestState::Draft);
        assert_eq!(denied(&mut req, &mut engine, &ctx), Some(403));
        ctx.principal_id = checker.to_string();
        assert_eq!(denied(&mut req, &mut engine, &ctx), Some(428));
        ctx.delegated_from_principals.insert(maker.to_string());
        assert_eq!(denied(&mut req, &mut engine, &ctx), Some(403));
        ctx.delegated_from_principals.clear();
        ctx.prior_step_ability = Some("inventory.movement.post".into());
        ctx.prior_step_principal_id = Some(checker.to_string());
        ctx.three_way_match_limit_minor = Some(1200);
        assert_eq!(denied(&mut req, &mut engine, &ctx), Some(403));
        ctx.prior_step_ability = None;
        engine.latch_bank_account_change(&org, &draft.payee_account, checker.as_str(), 40);
        assert_eq!(denied(&mut req, &mut engine, &ctx), Some(403));
        engine.confirm_first_successful_payment(&org, &draft.payee_account, maker.as_str(), 41)?;
        assert_eq!(budget.balances(), (cash(20)?, cash(30)?));
        let session = aifina_core::SessionId::from_parts(1, 0, 1);
        let proof = aifina_ports::HumanActorProof {
            actor_user_id: checker.clone(),
            session_id: session.clone(),
            proof_token: "confirmation".into(),
            issued_at_epoch_seconds: 40,
            max_age_seconds: 300,
        };
        let evidence = aifina_authz::TrustedMfaEvidence {
            actor_user_id: checker.clone(),
            session_id: session.clone(),
            factor_kind: "webauthn_passkey".into(),
            verified: true,
            issued_at_epoch_seconds: 40,
            payment_scope: Some((org.clone(), id.clone())),
            bound_operation: Some(ctx.ability_key.clone()),
            bound_amount_minor: Some(draft.amount.minor),
            bound_account: Some(draft.payee_account.clone()),
        };
        let mut emergency = aifina_authz::BreakGlassInput {
            active_persona: aifina_authz::PersonaId::Owner,
            actor_kind: aifina_core::ActorKind::Human,
            actor_user_id: &checker,
            session_id: &session,
            reason: "Emergency disbursement authorization",
            proof: None,
            trusted_evidence: Some(&evidence),
            now_secs: 42,
        };
        let mut urgent = req.clone();
        let mut emergency_budget = budget.clone();
        assert!(
            urgent
                .approve(
                    &mut emergency_budget,
                    &mut engine,
                    &ctx,
                    Some(&emergency),
                    &mut audit
                )
                .is_err()
        );
        emergency.proof = Some(&proof);
        urgent.approve(
            &mut emergency_budget,
            &mut engine,
            &ctx,
            Some(&emergency),
            &mut audit,
        )?;
        assert!(
            audit
                .entries
                .iter()
                .any(|e| e.action == "authz.sod.owner_break_glass" && e.severity == "critical")
        );
        ctx.mode = Some(SodGovernanceMode::SoloFasttrack);
        ctx.principal_id = maker.to_string();
        let mut blocking = BddsBudgetGuard::new(
            org.clone(),
            limit_id,
            cash(1249)?,
            cash(0)?,
            cash(0)?,
            LimitPolicy::BlockingEscalate,
        )?;
        let mut escalated = PaymentRequestService::new(draft.clone(), &org, &maker, false)?;
        assert_eq!(
            escalated.approve(&mut blocking, &mut engine, &ctx, None, &mut audit)?,
            Reservation::EscalatedCfo
        );
        assert_eq!(escalated.state(), PaymentRequestState::EscalatedCfo);
        assert_eq!(blocking.balances(), (cash(0)?, cash(0)?));
        assert_eq!(
            req.approve(&mut budget, &mut engine, &ctx, None, &mut audit)?,
            Reservation::Signalled
        );
        assert_eq!(req.state(), PaymentRequestState::ApprovedInCalendar);
        assert_eq!(budget.balances(), (cash(1270)?, cash(30)?));
        assert!(audit.entries.iter().any(|e| e.rule_code == "SOD-02"
            && e.action == "authz.sod.advisory_bypass"
            && e.principal_id == maker.as_str()));

        let other_id = PaymentId::from_parts(1, 0, 2);
        let other = PaymentRequestService::new(
            PaymentRequestDraft {
                id: other_id.clone(),
                ..draft
            },
            &org,
            &maker,
            false,
        )?;
        ctx.ability_key = "treasury.batch_build_payment_orders".into();
        let batch = BatchBuildPaymentOrdersCommand {
            request_ids: vec![id.clone(), other_id],
        };
        let candidate = |request, payer_inn| BatchCandidate {
            request,
            payer_inn,
            bec_quarantine_hold: false,
            payroll_preparer: None,
        };
        assert_eq!(
            batch
                .build(
                    &[
                        candidate(&req, "1234567890"),
                        candidate(&other, "2234567890")
                    ],
                    &mut engine,
                    &ctx,
                    &mut audit
                )
                .err()
                .ok_or("cross-INN")?
                .code,
            "aifina.auth.tax_hygiene_cross_inn_ban"
        );

        let row_id = PrefixedUlid::from_parts("txn", 1, 0, 1)?;
        let scope = StatementScope { org, account };
        let mut entry = RawBankStatementEntry {
            external_entry_id: "settlement".into(),
            provider_tx_id_mutable: false,
            rrn: None,
            sbp_trx_id: None,
            settled_rail: None,
            status: BankStatementEntryStatus::PendingHold,
            booking_date: day,
            amount: cash(421)?,
            is_credit: false,
            counterparty_name: String::new(),
            counterparty_inn: String::new(),
            purpose: String::new(),
            occurrence_seq: 0,
        };
        let pending =
            StatementDedupEngine::merge(&scope, &[], std::slice::from_ref(&entry), || {
                row_id.clone()
            })?;
        req.settle(&mut budget, &pending[0])?;
        assert_eq!(req.paid(), cash(0)?);
        entry.status = BankStatementEntryStatus::PostedSettled;
        let posted = StatementDedupEngine::merge(&scope, &pending, &[entry], || row_id.clone())?;
        req.settle(&mut budget, &posted[0])?;
        let mut req = PaymentRequestService::restore(
            req.draft().clone(),
            req.state(),
            req.settled_rows().clone(),
        )?;
        req.settle(&mut budget, &posted[0])?;
        assert_eq!(req.paid(), cash(421)?);
        assert_eq!(
            req.calendar_outflow()?
                .ok_or("missing approved outflow")?
                .1
                .cash,
            cash(-829)?
        );
        assert_eq!(req.state(), PaymentRequestState::PartiallyPaid);
        assert_eq!(budget.balances(), (cash(849)?, cash(451)?));
        let one = BatchBuildPaymentOrdersCommand {
            request_ids: vec![id],
        };
        let payroll = [BatchCandidate {
            request: &req,
            payer_inn: "1234567890",
            bec_quarantine_hold: false,
            payroll_preparer: Some(&maker),
        }];
        assert_eq!(
            one.build(&payroll, &mut engine, &ctx, &mut audit)
                .err()
                .ok_or("payroll MFA")?
                .status,
            403
        );
        ctx.solo_mfa_verified = true;
        assert_eq!(
            one.build(&payroll, &mut engine, &ctx, &mut audit)?[0].amount,
            cash(829)?
        );
        req.cancel(&mut budget)?;
        assert_eq!(budget.balances(), (cash(20)?, cash(451)?));
        Ok(())
    }
}
