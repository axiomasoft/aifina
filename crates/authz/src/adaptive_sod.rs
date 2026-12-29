//! Adaptive Segregation of Duties (`SOD-01..SOD-10`) facade delegating evaluation,
//! dual-control verification, latches, and break-glass to [`erp_sdk_authz::sod_engine`].

mod latches;

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorId, ActorKind, OrgId, ProblemDetails, SessionId};
use aifina_ports::HumanActorProof;
use erp_sdk_authz::sod_engine::{
    BatchSignItem as SdkBatchSignItem, GenericAdaptiveSodEngine, GenericBreakGlassInput,
    GenericSodContext, SodPolicyHooks,
};
use serde::{Deserialize, Serialize};

use crate::human_actor_proof::TrustedMfaEvidence;
use crate::persona_registry::PersonaId;
use crate::product_catalogs::AifinaSodRuleCatalog;
pub use crate::sod_approvals::{
    ApprovalDecision, ApprovalStatus, BackgroundJobStatus, BackgroundRunAsStep,
    BankAccountLatchState, DUAL_CONTROL_ESCALATION_SECS, DelegationRecord, DualControlApproval,
    DualControlDecisionOutcome, DualControlStore, revalidate_background_step,
};
pub use crate::sod_rules::{
    BatchSignItem, InMemorySodAuditSink, SOD_RULES, SodAuditRecord, SodAuditSink,
    SodGovernanceMode, SodRuleSpec, SodScope, resolve_effective_principal,
};
pub use erp_sdk_authz::sod_engine::BREAK_GLASS_MIN_REASON_CHARS;

const AIFINA_SOD_POLICY: SodPolicyHooks<'static> = SodPolicyHooks {
    latch_rule_code: "SOD-01",
    threshold_rule_code: "SOD-06",
    mfa_solo_rules: &["SOD-03", "SOD-10"],
    reason_solo_rule: "SOD-04",
    publish_gate_solo_rule: "SOD-09",
    shred_ability_key: "pii.subject.shred",
    default_dual_control_rule: "SOD-02",
    cross_entity_error_code: "aifina.auth.tax_hygiene_cross_inn_ban",
    retention_lock_error_code: "aifina.archive.legal_hold_locked",
};

const LATCH_CHECKED_ABILITIES: [&str; 2] =
    ["treasury.payment_request.approve", "bank.payment.sign_send"];

fn remap_problem(mut pd: ProblemDetails) -> ProblemDetails {
    if let Some(rest) = pd.code.strip_prefix("axioma.") {
        pd.code = format!("aifina.{rest}");
    }
    for v in &mut pd.violations {
        if v.code == "sod.batch.no_cross_entity_sign" {
            v.code = "sod.tax_hygiene.no_batch_cross_inn_sign".to_owned();
        }
    }
    if pd.status == 500 && pd.code.starts_with("aifina.") {
        let violations = pd.violations;
        let mut enriched = aifina_core::problem_from_code(&pd.code, &pd.detail);
        enriched.violations = violations;
        return enriched;
    }
    pd
}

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
    inner: GenericAdaptiveSodEngine,
    /// `DualControlApproval` store.
    pub approvals: DualControlStore,
}

impl AdaptiveSodEngine {
    /// Evaluates `SOD-01..SOD-10` at execution time and atomically writes any required audit record.
    pub fn evaluate_and_record<S: SodAuditSink>(
        &mut self,
        ctx: &SodExecutionContext,
        break_glass: Option<&BreakGlassInput<'_>>,
        audit_sink: &mut S,
    ) -> Result<SodEvalOutcome, ProblemDetails> {
        let sdk_ctx = GenericSodContext {
            org_id: ctx.org_id.clone(),
            mode: ctx.mode,
            resource_type: ctx.resource_type.clone(),
            resource_id: ctx.resource_id.clone(),
            ability_key: ctx.ability_key.clone(),
            principal_id: ctx.principal_id.clone(),
            delegated_from_principals: ctx.delegated_from_principals.clone(),
            prior_step_principal_id: ctx.prior_step_principal_id.clone(),
            prior_step_ability: ctx.prior_step_ability.clone(),
            amount_minor: ctx.amount_minor,
            threshold_limit_minor: ctx.three_way_match_limit_minor,
            latched_resource_key: ctx.bank_account_key.clone(),
            latch_checked_abilities: LATCH_CHECKED_ABILITIES
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
            batch_sign_items: ctx
                .batch_sign_items
                .iter()
                .map(|item| SdkBatchSignItem {
                    entity_tax_id: item.inn.clone(),
                    org_id: item.org_id.clone(),
                })
                .collect(),
            reason: ctx.reason.clone(),
            publish_gates_passed: ctx.publish_gates_passed,
            statutory_retain_until_secs: ctx.statutory_retain_until_secs,
            solo_mfa_verified: ctx.solo_mfa_verified,
            requires_dual_control: ctx.requires_dual_control,
            completed_approval_id: ctx.completed_approval_id.clone(),
            operation_digest: ctx.operation_digest.clone(),
            live_staff_epochs: ctx.live_staff_epochs.clone(),
            now_secs: ctx.now_secs,
        };
        let sdk_trusted = break_glass
            .and_then(|bg| bg.trusted_evidence)
            .map(TrustedMfaEvidence::to_axioma);
        let sdk_bg = break_glass.map(|bg| GenericBreakGlassInput {
            is_owner_persona: bg.active_persona == PersonaId::Owner,
            actor_kind: bg.actor_kind,
            actor_user_id: bg.actor_user_id,
            session_id: bg.session_id,
            reason: bg.reason,
            proof: bg.proof,
            trusted_evidence: sdk_trusted.as_ref(),
            now_secs: bg.now_secs,
        });

        std::mem::swap(&mut self.inner.approvals, &mut self.approvals.0);
        let result = self.inner.evaluate_and_record(
            &AifinaSodRuleCatalog,
            &AIFINA_SOD_POLICY,
            &sdk_ctx,
            sdk_bg.as_ref(),
            audit_sink,
        );
        std::mem::swap(&mut self.inner.approvals, &mut self.approvals.0);

        let outcome = result.map_err(remap_problem)?;
        Ok(SodEvalOutcome {
            allowed: outcome.allowed,
            bec_alert: outcome.alert_raised,
            audit_action: outcome.audit_action,
        })
    }
}
