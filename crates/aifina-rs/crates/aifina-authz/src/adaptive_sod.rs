//! Adaptive Segregation of Duties (`SOD-01..SOD-10`), `SOLO_FASTTRACK` vs `CONTROLLED_MATRIX`,
//! static role-union checks (`409`), dynamic `principal_id` checks (`403` / `428`), `SOD-01`
//! bank-account verification latch, non-disableable `SOD-08`, and `builtin.owner` Break-Glass
//! (`Access 02 §1`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, ProblemViolation, SessionId};
use aifina_ports::HumanActorProof;
use serde::{Deserialize, Serialize};

use crate::human_actor_proof::{
    HumanActorProofVerifier, OperationProofBinding, TrustedMfaEvidence,
};
use crate::persona_registry::PersonaId;
pub use crate::sod_approvals::{
    ApprovalDecision, ApprovalStatus, BackgroundJobStatus, BackgroundRunAsStep,
    BankAccountLatchState, DUAL_CONTROL_ESCALATION_SECS, DelegationRecord, DualControlApproval,
    DualControlDecisionOutcome, DualControlStore, revalidate_background_step,
};
pub use crate::sod_rules::{
    BatchSignItem, InMemorySodAuditSink, SOD_RULES, SodAuditRecord, SodAuditSink,
    SodGovernanceMode, SodRuleSpec, SodScope, resolve_effective_principal,
};

/// Minimum character count (trimmed) required for `builtin.owner` Break-Glass justification.
pub const BREAK_GLASS_MIN_REASON_CHARS: usize = 15;

/// Owner Break-Glass override input (`CONTROLLED_MATRIX` only, `builtin.owner` only).
#[derive(Debug, Clone)]
pub struct BreakGlassInput<'a> {
    /// Active persona (must be `PersonaId::Owner`).
    pub active_persona: PersonaId,
    /// Caller actor kind (must be `ActorKind::Human`).
    pub actor_kind: ActorKind,
    /// Authenticated actor ID.
    pub actor_user_id: &'a ActorId,
    /// Active session ID.
    pub session_id: &'a SessionId,
    /// Textual justification (`trimmed chars >= 15`).
    pub reason: &'a str,
    /// Fresh `HumanActorProof` (`<= 300s`).
    pub proof: Option<&'a HumanActorProof>,
    /// Server-side MFA evidence.
    pub trusted_evidence: Option<&'a TrustedMfaEvidence>,
    /// Server timestamp.
    pub now_secs: i64,
}

/// Rule-specific obligation flags for `SOLO_FASTTRACK` bypasses and `SOD-06`/`SOD-10` gates.
#[derive(Debug, Clone)]
pub struct SodExecutionContext {
    /// Organization ID.
    pub org_id: OrgId,
    /// Governance mode (`SOLO_FASTTRACK` or `CONTROLLED_MATRIX`).
    pub mode: Option<SodGovernanceMode>,
    /// Resource type (`party_bank_account`, `trs_payment_request`, `pay_calc_register`, ...).
    pub resource_type: String,
    /// Target resource ID.
    pub resource_id: String,
    /// Ability key being executed (`ability_b` or batch/single action).
    pub ability_key: String,
    /// Real human `principal_id` from `resolve_effective_principal`.
    pub principal_id: String,
    /// Additional principals linked via 1-hop delegation (`from_user_id`).
    pub delegated_from_principals: BTreeSet<String>,
    /// Prior step principal ID on the same resource lifecycle (`ability_a` actor), if any.
    pub prior_step_principal_id: Option<String>,
    /// Explicitly triggered rule code when known.
    pub prior_step_ability: Option<String>,
    /// Optional monetary amount in minor units (`SOD-06` 3-Way Match threshold).
    pub amount_minor: Option<i64>,
    /// `SOD-06` threshold (`three_way_match_limit`).
    pub three_way_match_limit_minor: Option<i64>,
    /// `SOD-01` bank account key when approving/paying a bank account.
    pub bank_account_key: Option<String>,
    /// `SOD-08` batch signing items (checked even for a single signer!).
    pub batch_sign_items: Vec<BatchSignItem>,
    /// `SOD-04` reason string.
    pub reason: Option<String>,
    /// `SOD-09` whether all 4 `PublishGatekeeper` gates passed.
    pub publish_gates_passed: bool,
    /// `SOD-10` statutory retention lock expiration (`retain_until_secs > now_secs` -> always blocked).
    pub statutory_retain_until_secs: Option<i64>,
    /// `SOD-03`/`SOD-10` fresh MFA verification status for solo mode.
    pub solo_mfa_verified: bool,
    /// Whether `DualControl` second approval is required in `CONTROLLED_MATRIX`.
    pub requires_dual_control: bool,
    /// Pre-existing completed approval ID if second approver already approved.
    pub completed_approval_id: Option<String>,
    /// Canonical RFC 8785 JCS SHA-256 operation digest binding dual-control execution to the
    /// exact approved payload (mandatory whenever `completed_approval_id` is verified).
    pub operation_digest: Option<String>,
    /// Live `staff_epoch` map per principal used to re-verify both dual-control signers at commit.
    pub live_staff_epochs: BTreeMap<String, u64>,
    /// Current timestamp (Unix epoch seconds).
    pub now_secs: i64,
}

impl SodExecutionContext {
    /// Creates a minimal execution context for `org_id`, `principal_id`, and `ability_key`.
    #[must_use]
    pub fn new(
        org_id: OrgId,
        principal_id: impl Into<String>,
        ability_key: impl Into<String>,
        resource_type: impl Into<String>,
        resource_id: impl Into<String>,
        now_secs: i64,
    ) -> Self {
        Self {
            org_id,
            mode: None,
            resource_type: resource_type.into(),
            resource_id: resource_id.into(),
            ability_key: ability_key.into(),
            principal_id: principal_id.into(),
            delegated_from_principals: BTreeSet::new(),
            prior_step_principal_id: None,
            prior_step_ability: None,
            amount_minor: None,
            three_way_match_limit_minor: None,
            bank_account_key: None,
            batch_sign_items: Vec::new(),
            reason: None,
            publish_gates_passed: false,
            statutory_retain_until_secs: None,
            solo_mfa_verified: false,
            requires_dual_control: false,
            completed_approval_id: None,
            operation_digest: None,
            live_staff_epochs: BTreeMap::new(),
            now_secs,
        }
    }
}

/// Outcome of [`AdaptiveSodEngine::evaluate_and_record`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SodEvalOutcome {
    /// Whether the operation may proceed immediately.
    pub allowed: bool,
    /// Advisory BEC alert raised (`SOD-01` in `SOLO_FASTTRACK`).
    pub bec_alert: bool,
    /// Recorded audit action if bypass or Break-Glass occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit_action: Option<String>,
}

/// Adaptive Segregation of Duties engine (`SOD-01..SOD-10`).
#[derive(Debug, Default, Clone)]
pub struct AdaptiveSodEngine {
    bank_account_latches: BTreeMap<(String, String), BankAccountLatchState>,
    /// `DualControlApproval` store.
    pub approvals: DualControlStore,
}

impl AdaptiveSodEngine {
    /// Checks static SoD over `∪ abilities(user)` (`CONTROLLED_MATRIX` -> `HTTP 409 aifina.auth.sod_conflict`).
    pub fn check_static_role_union(
        mode: SodGovernanceMode,
        user_union_abilities: &[String],
    ) -> Result<Option<String>, ProblemDetails> {
        let set: BTreeSet<&str> = user_union_abilities.iter().map(String::as_str).collect();
        for rule in SOD_RULES {
            if rule.scope == SodScope::BatchExecution {
                continue;
            }
            let has_a = rule.ability_a.iter().any(|a| set.contains(a));
            let has_b = rule.ability_b.iter().any(|b| set.contains(b));
            if has_a && has_b {
                match mode {
                    SodGovernanceMode::ControlledMatrix => {
                        return Err(ProblemDetails::from_code(
                            "aifina.auth.sod_conflict",
                            format!(
                                "static union SoD violation `{}`: conflicting abilities across assigned roles",
                                rule.code
                            ),
                        )
                        .with_status(409)
                        .with_violations(vec![ProblemViolation {
                            field: "roles".to_owned(),
                            code: rule.code.to_owned(),
                            message: rule.rationale.to_owned(),
                        }]));
                    }
                    SodGovernanceMode::SoloFasttrack => {
                        return Ok(Some(format!("advisory_warn:{}", rule.code)));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Latches a newly created or modified counterparty bank account for `SOD-01`.
    pub fn latch_bank_account_change(
        &mut self,
        org_id: &OrgId,
        bank_account_key: &str,
        creator_principal_id: &str,
        now_secs: i64,
    ) {
        self.bank_account_latches.insert(
            (org_id.as_str().to_owned(), bank_account_key.to_owned()),
            BankAccountLatchState::UnverifiedFirstPayment {
                creator_principal_id: creator_principal_id.to_owned(),
                changed_at_secs: now_secs,
            },
        );
    }

    /// Confirms the first successful payment on a latched bank account by a distinct principal,
    /// lifting the `SOD-01` block.
    pub fn confirm_first_successful_payment(
        &mut self,
        org_id: &OrgId,
        bank_account_key: &str,
        approver_principal_id: &str,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        let key = (org_id.as_str().to_owned(), bank_account_key.to_owned());
        if let Some(BankAccountLatchState::UnverifiedFirstPayment {
            creator_principal_id,
            ..
        }) = self.bank_account_latches.get(&key)
            && creator_principal_id == approver_principal_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.sod_conflict",
                "SOD-01: first successful payment on new/changed bank account must be confirmed by a different principal",
            ));
        }
        self.bank_account_latches.insert(
            key,
            BankAccountLatchState::Verified {
                verified_by_principal_id: approver_principal_id.to_owned(),
                verified_at_secs: now_secs,
            },
        );
        Ok(())
    }

    /// Returns current `SOD-01` latch state for `(org_id, bank_account_key)`.
    #[must_use]
    pub fn bank_account_latch(
        &self,
        org_id: &OrgId,
        bank_account_key: &str,
    ) -> Option<&BankAccountLatchState> {
        self.bank_account_latches
            .get(&(org_id.as_str().to_owned(), bank_account_key.to_owned()))
    }

    /// Evaluates `SOD-01..SOD-10` at execution time and atomically writes any required audit record.
    pub fn evaluate_and_record<S: SodAuditSink>(
        &mut self,
        ctx: &SodExecutionContext,
        break_glass: Option<&BreakGlassInput<'_>>,
        audit_sink: &mut S,
    ) -> Result<SodEvalOutcome, ProblemDetails> {
        let mode = ctx.mode.unwrap_or(SodGovernanceMode::ControlledMatrix);

        if !ctx.batch_sign_items.is_empty() {
            let mut distinct_inns = BTreeSet::new();
            let mut distinct_orgs = BTreeSet::new();
            for item in &ctx.batch_sign_items {
                distinct_inns.insert(item.inn.trim());
                if let Some(oid) = &item.org_id {
                    distinct_orgs.insert(oid.as_str());
                }
            }
            if distinct_inns.len() > 1 || distinct_orgs.len() > 1 {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.tax_hygiene_cross_inn_ban",
                    "SOD-08 (Art. 86 NK RF): batch signing across multiple legal entity INNs is prohibited in all modes",
                )
                .with_violations(vec![ProblemViolation {
                    field: "targets".to_owned(),
                    code: "sod.tax_hygiene.no_batch_cross_inn_sign".to_owned(),
                    message: "All batch-signed documents must share one INN and org_id".to_owned(),
                }]));
            }
        }

        if ctx.ability_key == "pii.subject.shred"
            && let Some(retain_until) = ctx.statutory_retain_until_secs
            && retain_until > ctx.now_secs
        {
            return Err(ProblemDetails::from_code(
                "aifina.archive.legal_hold_locked",
                format!(
                    "SOD-10: statutory retention deadline ({retain_until} > {}) is binding and cannot be bypassed",
                    ctx.now_secs
                ),
            ));
        }

        let conflict_rule = self.detect_dynamic_conflict(ctx);
        let Some(rule) = conflict_rule else {
            if mode == SodGovernanceMode::ControlledMatrix && ctx.requires_dual_control {
                if let Some(bg) = break_glass {
                    return self.execute_owner_break_glass(&SOD_RULES[1], ctx, bg, audit_sink);
                }
                let Some(approval_id) = ctx.completed_approval_id.as_deref() else {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.dual_control_required",
                        "DualControlObligation pending second approver decision",
                    ));
                };
                let expected_digest = ctx.operation_digest.as_deref().ok_or_else(|| {
                    ProblemDetails::from_code(
                        "aifina.validation.invalid_payload",
                        "dual-control execution requires canonical operation_digest",
                    )
                })?;
                self.approvals.verify_and_consume(
                    approval_id,
                    &ctx.org_id,
                    &ctx.ability_key,
                    &ctx.resource_id,
                    expected_digest,
                    |uid| ctx.live_staff_epochs.get(uid).copied().unwrap_or(1),
                )?;
            }
            return Ok(SodEvalOutcome {
                allowed: true,
                bec_alert: false,
                audit_action: None,
            });
        };

        if mode == SodGovernanceMode::SoloFasttrack {
            self.enforce_solo_obligations(rule.code, ctx)?;
            let action = "authz.sod.advisory_bypass".to_owned();
            audit_sink.record_in_tx(SodAuditRecord {
                action: action.clone(),
                severity: "advisory".to_owned(),
                org_id: ctx.org_id.clone(),
                principal_id: ctx.principal_id.clone(),
                rule_code: rule.code.to_owned(),
                object_id: ctx.resource_id.clone(),
                reason: ctx
                    .reason
                    .clone()
                    .unwrap_or_else(|| format!("solo advisory bypass for {}", rule.code)),
            })?;
            return Ok(SodEvalOutcome {
                allowed: true,
                bec_alert: rule.code == "SOD-01",
                audit_action: Some(action),
            });
        }

        if let Some(bg) = break_glass {
            return self.execute_owner_break_glass(rule, ctx, bg, audit_sink);
        }

        if ctx.requires_dual_control && ctx.completed_approval_id.is_none() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.dual_control_required",
                format!("{}: second approver required via authz_approval", rule.code),
            ));
        }

        Err(ProblemDetails::from_code(
            "aifina.auth.sod_conflict",
            format!(
                "{} violation: principal `{}` cannot perform both sides (`{}`)",
                rule.code, ctx.principal_id, rule.rationale
            ),
        )
        .with_violations(vec![ProblemViolation {
            field: "principalId".to_owned(),
            code: rule.code.to_owned(),
            message: rule.rationale.to_owned(),
        }]))
    }

    fn detect_dynamic_conflict(&self, ctx: &SodExecutionContext) -> Option<&'static SodRuleSpec> {
        if let Some(acct_key) = ctx.bank_account_key.as_deref()
            && matches!(
                ctx.ability_key.as_str(),
                "treasury.payment_request.approve" | "bank.payment.sign_send"
            )
            && let Some(BankAccountLatchState::UnverifiedFirstPayment {
                creator_principal_id,
                ..
            }) = self.bank_account_latch(&ctx.org_id, acct_key)
            && self.is_same_principal(ctx, creator_principal_id)
        {
            return SOD_RULES.iter().find(|r| r.code == "SOD-01");
        }

        let prior_principal = ctx.prior_step_principal_id.as_deref()?;
        if !self.is_same_principal(ctx, prior_principal) {
            return None;
        }
        let prior_ab = ctx.prior_step_ability.as_deref()?;

        for rule in SOD_RULES {
            if rule.scope == SodScope::BatchExecution {
                continue;
            }
            if rule.ability_a.contains(&prior_ab)
                && rule.ability_b.contains(&ctx.ability_key.as_str())
            {
                if rule.code == "SOD-06"
                    && let (Some(amt), Some(limit)) =
                        (ctx.amount_minor, ctx.three_way_match_limit_minor)
                    && amt <= limit
                {
                    return None;
                }
                return Some(rule);
            }
        }
        None
    }

    fn is_same_principal(&self, ctx: &SodExecutionContext, other: &str) -> bool {
        ctx.principal_id == other || ctx.delegated_from_principals.contains(other)
    }

    fn enforce_solo_obligations(
        &self,
        rule_code: &str,
        ctx: &SodExecutionContext,
    ) -> Result<(), ProblemDetails> {
        match rule_code {
            "SOD-03" if !ctx.solo_mfa_verified => {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    "SOD-03 in SOLO_FASTTRACK requires step-up MFA verification",
                ));
            }
            "SOD-04"
                if ctx
                    .reason
                    .as_deref()
                    .map(str::trim)
                    .is_none_or(str::is_empty) =>
            {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "SOD-04 requires non-empty reason (ReasonRequiredObligation)",
                ));
            }
            "SOD-09" if !ctx.publish_gates_passed => {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "SOD-09 in SOLO_FASTTRACK requires all 4 PublishGatekeeper gates to pass",
                ));
            }
            "SOD-10" if !ctx.solo_mfa_verified => {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    "SOD-10 in SOLO_FASTTRACK requires MFA verification",
                ));
            }
            _ => {}
        }
        Ok(())
    }

    fn execute_owner_break_glass<S: SodAuditSink>(
        &self,
        rule: &SodRuleSpec,
        ctx: &SodExecutionContext,
        bg: &BreakGlassInput<'_>,
        audit_sink: &mut S,
    ) -> Result<SodEvalOutcome, ProblemDetails> {
        if bg.active_persona != PersonaId::Owner || bg.actor_kind != ActorKind::Human {
            return Err(ProblemDetails::from_code(
                "aifina.auth.sod_conflict",
                "Break-Glass override is restricted strictly to interactive human builtin.owner",
            ));
        }
        let trimmed_reason = bg.reason.trim();
        if trimmed_reason.chars().count() < BREAK_GLASS_MIN_REASON_CHARS {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!(
                    "Break-Glass reason must be at least {BREAK_GLASS_MIN_REASON_CHARS} non-whitespace characters"
                ),
            ));
        }
        let op_binding = OperationProofBinding {
            ability_key: ctx.ability_key.clone(),
            amount_minor: ctx.amount_minor,
            account: ctx.bank_account_key.clone(),
        };
        HumanActorProofVerifier::verify(
            bg.proof,
            bg.trusted_evidence,
            bg.actor_user_id,
            bg.session_id,
            Some(&op_binding),
            bg.now_secs,
        )?;
        let action = "authz.sod.owner_break_glass".to_owned();
        audit_sink.record_in_tx(SodAuditRecord {
            action: action.clone(),
            severity: "critical".to_owned(),
            org_id: ctx.org_id.clone(),
            principal_id: ctx.principal_id.clone(),
            rule_code: rule.code.to_owned(),
            object_id: ctx.resource_id.clone(),
            reason: trimmed_reason.to_owned(),
        })?;
        Ok(SodEvalOutcome {
            allowed: true,
            bec_alert: rule.code == "SOD-01",
            audit_action: Some(action),
        })
    }
}
