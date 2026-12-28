//! Synchronous Policy Decision Point (`Pdp::evaluate()` `<= 2 us`), `0 TTL` invalidation via
//! `authz_rules_version`, and RFC 8785 JCS `CanonicalDecisionTrace` (`Access 01 §3, §5–6`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorKind, DecisionRefId, OrgId, ProblemDetails, TenantCtx, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

use crate::ability_catalog::{AbilityBitMask, WriteTier, lookup_ability};
pub use crate::boundary_abac::{
    AbacCondition, AbacContext, BoundaryFreePayloadValidator, FORBIDDEN_BOUNDARY_KEYS,
};
use crate::persona_registry::{PersonaId, PersonaRoleRegistry};

pub use erp_sdk_authz::pdp::{
    DecisionEffect, GenericPdp, GenericPdpDecision, GenericSubjectSnapshot, PdpObligations,
};

/// Canonical decision trace serialized strictly via RFC 8785 JCS (`explain` endpoint).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanonicalDecisionTrace {
    /// Deterministic decision reference (`dec_...`).
    pub decision_ref: String,
    /// Organization ID.
    pub org_id: String,
    /// User ID.
    pub user_id: String,
    /// Active persona (`|active_persona| == 1`).
    pub active_persona: String,
    /// Evaluated ability key.
    pub ability_key: String,
    /// Final effect (`allow` or `deny`).
    pub effect: DecisionEffect,
    /// Rules version snapshot used.
    pub authz_rules_version: u64,
    /// Machine reason code.
    pub reason_code: String,
    /// Obligations attached when allowed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub obligations: Option<PdpObligations>,
}

/// Full result of [`Pdp::evaluate`].
#[derive(Debug, Clone)]
pub struct PdpDecision {
    /// Effect (`Allow` or `Deny`).
    pub effect: DecisionEffect,
    /// Obligations when allowed.
    pub obligations: Option<PdpObligations>,
    /// Problem details when denied.
    pub denial: Option<ProblemDetails>,
    /// Machine reason code.
    pub reason_code: &'static str,
}

impl PdpDecision {
    /// Converts this decision into a `CanonicalDecisionTrace`.
    #[must_use]
    pub fn to_canonical_trace(
        &self,
        snapshot: &SubjectSnapshot,
        ability_key: &str,
    ) -> CanonicalDecisionTrace {
        let decision_ref = DecisionRefId::generate().to_string();
        CanonicalDecisionTrace {
            decision_ref,
            org_id: snapshot.org_id.to_string(),
            user_id: snapshot.user_id.clone(),
            active_persona: snapshot.active_persona.as_str().to_owned(),
            ability_key: ability_key.to_owned(),
            effect: self.effect,
            authz_rules_version: snapshot.rules_version,
            reason_code: self.reason_code.to_owned(),
            obligations: self.obligations.clone(),
        }
    }

    const fn deny(code: &'static str, denial: ProblemDetails) -> Self {
        Self {
            effect: DecisionEffect::Deny,
            obligations: None,
            denial: Some(denial),
            reason_code: code,
        }
    }
}

/// Precomputed in-memory authorization snapshot for `(org_id, user_id, active_persona)`.
#[derive(Debug, Clone)]
pub struct SubjectSnapshot {
    /// Organization ID.
    pub org_id: OrgId,
    /// User ID.
    pub user_id: String,
    /// Caller actor kind.
    pub actor_kind: ActorKind,
    /// Whether this session was delegated by an AI agent.
    pub delegated_by_ai: bool,
    /// Single active persona (`|active_persona| == 1`).
    pub active_persona: PersonaId,
    /// `authz_rules_version` at snapshot compilation time.
    pub rules_version: u64,
    /// `user_positive_abilities ∩ persona_mask` (with `ai_forbidden` cleared for AI).
    pub effective_mask: AbilityBitMask,
    abac_by_bit: Vec<(u8, AbacCondition)>,
    /// Direction visibility scope (`["*"]` or specific `dir_...` IDs; empty = none).
    pub direction_scope: Vec<String>,
    /// Explicit resource grants for `executive_payroll` secrets (`authz_resource_grant`).
    pub executive_secret_grants: BTreeSet<String>,
    /// Derived strictly from `effective_mask` containing `payroll.sensitive.read`.
    pub read_sensitive: bool,
    /// Deterministic SHA-256 Merkle root over visible MCP/session ability keys.
    pub catalog_merkle_root: String,
    /// Server timestamp when this snapshot was compiled (Unix epoch seconds).
    pub compiled_at_secs: i64,
    /// Earliest future timestamp when any underlying assignment expires (`valid_to_secs`) or
    /// activates (`valid_from_secs`); cache MUST recompile when `now_secs >= next_transition_at_secs`.
    pub next_transition_at_secs: Option<i64>,
}

impl SubjectSnapshot {
    /// Compiles a fresh [`SubjectSnapshot`] from `registry` for `active_persona`.
    /// Fails closed if the user has no active role or `active_persona` is not in `allowed_personas`.
    #[allow(clippy::too_many_arguments)]
    pub fn compile(
        registry: &PersonaRoleRegistry,
        org_id: &OrgId,
        user_id: &str,
        actor_kind: ActorKind,
        delegated_by_ai: bool,
        active_persona: PersonaId,
        direction_scope: Vec<String>,
        executive_secret_grants: BTreeSet<String>,
        now_secs: i64,
    ) -> Result<Self, ProblemDetails> {
        let allowed = registry.allowed_personas(org_id, user_id, now_secs);
        if allowed.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                format!("user `{user_id}` has no active assigned roles in org `{org_id}`"),
            ));
        }
        if !allowed.contains(&active_persona) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                format!(
                    "persona `{}` is not permitted by assigned roles for user `{user_id}`",
                    active_persona.as_str()
                ),
            ));
        }

        let persona_spec = active_persona.spec();
        let mut user_mask = AbilityBitMask::EMPTY;
        let mut abac_map: BTreeMap<u8, Vec<AbacCondition>> = BTreeMap::new();

        for role in registry.active_user_roles(org_id, user_id, now_secs) {
            for grant in &role.abilities {
                if let Some(spec) = lookup_ability(&grant.ability_key) {
                    user_mask = user_mask.with_bit(spec.bit_index);
                    let cond = match grant.condition_axf.as_deref() {
                        Some(raw) => AbacCondition::parse_axf(raw)?,
                        None if spec.amount_limit_required => AbacCondition::AmountLimit {
                            max_minor: None,
                            unlimited: false,
                        },
                        None => AbacCondition::Unrestricted,
                    };
                    abac_map.entry(spec.bit_index).or_default().push(cond);
                }
            }
        }

        let mut effective_mask = user_mask.intersect(persona_spec.ability_mask);
        if actor_kind == ActorKind::Ai || delegated_by_ai {
            effective_mask = effective_mask.without_ai_forbidden();
        }

        let abac_by_bit: Vec<(u8, AbacCondition)> = abac_map
            .into_iter()
            .filter(|(bit, _)| effective_mask.contains_bit(*bit))
            .map(|(bit, conds)| {
                let combined = if conds.len() == 1 {
                    conds
                        .into_iter()
                        .next()
                        .unwrap_or(AbacCondition::Unrestricted)
                } else {
                    AbacCondition::Any(conds)
                };
                (bit, combined)
            })
            .collect();

        let rules_version = registry.rules_version(org_id);
        let read_sensitive = lookup_ability("payroll.sensitive.read")
            .is_some_and(|s| effective_mask.contains_bit(s.bit_index));

        let visible_keys = effective_mask.to_sorted_keys();
        let catalog_merkle_root =
            compute_catalog_merkle_root(active_persona.as_str(), rules_version, &visible_keys)?;
        let next_transition_at_secs =
            registry.next_assignment_transition_secs(org_id, user_id, now_secs);

        Ok(Self {
            org_id: org_id.clone(),
            user_id: user_id.to_owned(),
            actor_kind,
            delegated_by_ai,
            active_persona,
            rules_version,
            effective_mask,
            abac_by_bit,
            direction_scope,
            executive_secret_grants,
            read_sensitive,
            catalog_merkle_root,
            compiled_at_secs: now_secs,
            next_transition_at_secs,
        })
    }

    /// Returns `true` iff `ability_key` is in `effective_mask`.
    #[must_use]
    pub fn has_effective_ability(&self, ability_key: &str) -> bool {
        lookup_ability(ability_key)
            .is_some_and(|spec| self.effective_mask.contains_bit(spec.bit_index))
    }

    fn abac_for_bit(&self, bit: u8) -> Option<&AbacCondition> {
        self.abac_by_bit
            .iter()
            .find(|(b, _)| *b == bit)
            .map(|(_, cond)| cond)
    }
}

/// Computes deterministic RFC 8785 JCS SHA-256 `catalogMerkleRoot` over effective persona abilities.
pub fn compute_catalog_merkle_root(
    persona: &str,
    rules_version: u64,
    sorted_keys: &[&str],
) -> Result<String, ProblemDetails> {
    let payload = serde_json::json!({
        "persona": persona,
        "rulesVersion": rules_version,
        "abilities": sorted_keys,
    });
    // A placeholder digest would make different catalogs look identical, so fail instead.
    jcs_sha256_hex(&payload).map_err(|e| {
        ProblemDetails::from_code("aifina.infra.canonicalization_failed", e.to_string())
    })
}

/// Prepared command token capturing the `authz_rules_version` at prepare time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreparedAuthzCommand {
    /// Command ability key.
    pub ability_key: String,
    /// `authz_rules_version` observed during `prepare`.
    pub prepared_rules_version: u64,
    /// ABAC attributes bound at prepare time.
    pub abac: AbacContext,
}

/// Synchronous Policy Decision Point (`p99 <= 2 us`, `0 TTL` invalidation via `authz_rules_version`).
#[derive(Debug, Default, Clone, Copy)]
pub struct Pdp;

impl Pdp {
    /// Evaluates whether `snapshot` may execute `ability_key` under `abac` at `current_rules_version`.
    #[must_use]
    pub fn evaluate(
        &self,
        snapshot: &SubjectSnapshot,
        current_rules_version: u64,
        ability_key: &str,
        abac: &AbacContext,
    ) -> PdpDecision {
        if snapshot.rules_version != current_rules_version {
            return PdpDecision::deny(
                "aifina.auth.policy_epoch_stale",
                ProblemDetails::from_code(
                    "aifina.auth.policy_epoch_stale",
                    format!(
                        "snapshot authz_rules_version {} != active {}",
                        snapshot.rules_version, current_rules_version
                    ),
                ),
            );
        }
        let Some(spec) = lookup_ability(ability_key) else {
            return PdpDecision::deny(
                "aifina.auth.permission_denied",
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!("unknown ability `{ability_key}`"),
                ),
            );
        };
        if spec.ai_forbidden && (snapshot.actor_kind == ActorKind::Ai || snapshot.delegated_by_ai) {
            return PdpDecision::deny(
                "aifina.auth.ai_execution_forbidden",
                ProblemDetails::from_code(
                    "aifina.auth.ai_execution_forbidden",
                    format!("ability `{ability_key}` has ai_forbidden=true"),
                ),
            );
        }
        if !snapshot.effective_mask.contains_bit(spec.bit_index) {
            return PdpDecision::deny(
                "aifina.auth.permission_denied",
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!(
                        "persona `{}` lacks ability `{ability_key}`",
                        snapshot.active_persona.as_str()
                    ),
                ),
            );
        }
        if snapshot.active_persona == PersonaId::ExternalAuditor
            && spec.write_tier > WriteTier::Tier0Read
        {
            return PdpDecision::deny(
                "aifina.auth.permission_denied",
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "external_auditor is strictly read-only (write_tier == 0)",
                ),
            );
        }
        if let Some(raw_dir) = abac.resource_direction_id.as_deref() {
            if raw_dir.trim().is_empty() {
                return PdpDecision::deny(
                    "aifina.auth.direction_scope_unknown",
                    ProblemDetails::from_code(
                        "aifina.auth.direction_scope_unknown",
                        "target resource direction_id is empty or unknown",
                    ),
                );
            }
            if !AbacCondition::DirectionScope.evaluate(
                &snapshot.user_id,
                &snapshot.direction_scope,
                abac,
            ) {
                let detail = if snapshot.active_persona == PersonaId::WarehouseMarketplace {
                    "warehouse_marketplace access outside assigned direction_scope"
                } else {
                    "access outside assigned direction_scope"
                };
                return PdpDecision::deny(
                    "aifina.auth.permission_denied",
                    ProblemDetails::from_code("aifina.auth.permission_denied", detail),
                );
            }
        } else if snapshot.active_persona == PersonaId::WarehouseMarketplace
            && spec.write_tier > WriteTier::Tier0Read
            && !AbacCondition::DirectionScope.evaluate(
                &snapshot.user_id,
                &snapshot.direction_scope,
                abac,
            )
        {
            return PdpDecision::deny(
                "aifina.auth.permission_denied",
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    "warehouse_marketplace access outside assigned direction_scope",
                ),
            );
        }
        if let Some(cond) = snapshot.abac_for_bit(spec.bit_index) {
            if !cond.evaluate(&snapshot.user_id, &snapshot.direction_scope, abac) {
                return PdpDecision::deny(
                    "aifina.auth.permission_denied",
                    ProblemDetails::from_code(
                        "aifina.auth.permission_denied",
                        format!("ABAC condition failed for ability `{ability_key}`"),
                    ),
                );
            }
        } else if spec.amount_limit_required {
            return PdpDecision::deny(
                "aifina.auth.permission_denied",
                ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!("missing amount limit for `{ability_key}` (fail-closed)"),
                ),
            );
        }
        if abac.is_executive_secret {
            let has_grant = abac
                .resource_id
                .as_deref()
                .is_some_and(|rid| snapshot.executive_secret_grants.contains(rid));
            if !has_grant {
                return PdpDecision::deny(
                    "aifina.auth.permission_denied",
                    ProblemDetails::from_code(
                        "aifina.auth.permission_denied",
                        "executive_payroll secret requires explicit authz_resource_grant",
                    ),
                );
            }
        }
        let audit_read = spec.sensitivity.requires_audit_read()
            || snapshot.active_persona == PersonaId::ExternalAuditor;
        PdpDecision {
            effect: DecisionEffect::Allow,
            obligations: Some(PdpObligations {
                requires_mfa: spec.requires_mfa,
                audit_read,
                sensitivity: spec.sensitivity,
            }),
            denial: None,
            reason_code: "allow",
        }
    }

    /// Re-verifies a previously prepared command at commit time with `0 TTL` revocation check.
    #[must_use]
    pub fn verify_prepared_at_commit(
        &self,
        prepared: &PreparedAuthzCommand,
        fresh_snapshot: &SubjectSnapshot,
        current_rules_version: u64,
    ) -> PdpDecision {
        if prepared.prepared_rules_version != current_rules_version {
            return PdpDecision::deny(
                "aifina.auth.policy_epoch_stale",
                ProblemDetails::from_code(
                    "aifina.auth.policy_epoch_stale",
                    format!(
                        "prepared rules_version {} revoked by current {}",
                        prepared.prepared_rules_version, current_rules_version
                    ),
                ),
            );
        }
        self.evaluate(
            fresh_snapshot,
            current_rules_version,
            &prepared.ability_key,
            &prepared.abac,
        )
    }

    /// Evaluates an operation against the live server [`TenantCtx`], active role assignment,
    /// policy epoch, and direction scope for a specific [`ScopeCheckStage`].
    ///
    /// - Unknown or empty direction scope stops the query and returns
    ///   [`ContextRecoveryAction::ReturnToOrgSelection`] while keeping the previous confirmed profile.
    /// - Organization, actor, role, or direction mismatches fail closed for every persona.
    #[allow(clippy::too_many_arguments)]
    #[must_use]
    pub fn evaluate_for_context(
        &self,
        registry: &PersonaRoleRegistry,
        ctx: &TenantCtx,
        snapshot: &SubjectSnapshot,
        stage: ScopeCheckStage,
        ability_key: &str,
        abac: &AbacContext,
        now_secs: i64,
    ) -> ContextBoundDecision {
        if ctx.org_id != snapshot.org_id {
            return ContextBoundDecision::deny(
                "aifina.auth.org_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.org_mismatch",
                    format!(
                        "context org `{}` does not match snapshot org `{}`",
                        ctx.org_id, snapshot.org_id
                    ),
                ),
                ContextRecoveryAction::ReturnToOrgSelection,
            );
        }
        if ctx.actor_id.as_str() != snapshot.user_id {
            return ContextBoundDecision::deny(
                "aifina.auth.context_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.context_mismatch",
                    format!(
                        "context actor `{}` does not match snapshot user `{}`",
                        ctx.actor_id, snapshot.user_id
                    ),
                ),
                ContextRecoveryAction::ReturnToOrgSelection,
            );
        }
        if ctx.actor_kind != snapshot.actor_kind {
            return ContextBoundDecision::deny(
                "aifina.auth.context_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.context_mismatch",
                    format!(
                        "context actor_kind `{:?}` does not match snapshot actor_kind `{:?}`",
                        ctx.actor_kind, snapshot.actor_kind
                    ),
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }
        if PersonaId::parse(&ctx.active_role_id) != Some(snapshot.active_persona) {
            return ContextBoundDecision::deny(
                "aifina.auth.context_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.context_mismatch",
                    format!(
                        "context active_role_id `{}` does not match snapshot persona `{}`",
                        ctx.active_role_id,
                        snapshot.active_persona.as_str()
                    ),
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }

        let live_rv = match registry.verify_active_assignment(
            &ctx.org_id,
            &snapshot.user_id,
            snapshot.active_persona,
            now_secs,
        ) {
            Ok(rv) => rv,
            Err(denial) => {
                let code = if denial.code == "aifina.auth.assignment_expired" {
                    "aifina.auth.assignment_expired"
                } else {
                    "aifina.auth.permission_denied"
                };
                return ContextBoundDecision::deny(
                    code,
                    denial,
                    ContextRecoveryAction::CancelWriteAndReRead,
                );
            }
        };

        if snapshot
            .next_transition_at_secs
            .is_some_and(|transition| now_secs >= transition)
        {
            return ContextBoundDecision::deny(
                "aifina.auth.assignment_expired",
                ProblemDetails::from_code(
                    "aifina.auth.assignment_expired",
                    format!(
                        "snapshot assignment transition expired at or before {now_secs} in org `{}`",
                        ctx.org_id
                    ),
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }

        if ctx.policy_epoch != live_rv || snapshot.rules_version != live_rv {
            return ContextBoundDecision::deny(
                "aifina.auth.policy_epoch_stale",
                ProblemDetails::from_code(
                    "aifina.auth.policy_epoch_stale",
                    format!(
                        "context policy_epoch {} / snapshot {} != active {live_rv}",
                        ctx.policy_epoch, snapshot.rules_version
                    ),
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }

        let parsed_ctx_scope = match parse_direction_scope(&ctx.visible_direction_ids) {
            Ok(scope) => scope,
            Err(denial) => {
                return ContextBoundDecision::deny(
                    "aifina.auth.direction_scope_unknown",
                    denial,
                    ContextRecoveryAction::ReturnToOrgSelection,
                );
            }
        };
        if snapshot.direction_scope.is_empty()
            || snapshot.direction_scope.iter().any(|d| d.trim().is_empty())
        {
            return ContextBoundDecision::deny(
                "aifina.auth.direction_scope_unknown",
                ProblemDetails::from_code(
                    "aifina.auth.direction_scope_unknown",
                    "snapshot direction_scope is empty or contains unknown entries",
                ),
                ContextRecoveryAction::ReturnToOrgSelection,
            );
        }
        if parsed_ctx_scope != snapshot.direction_scope {
            return ContextBoundDecision::deny(
                "aifina.auth.direction_scope_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.direction_scope_mismatch",
                    "context visible_direction_ids does not match snapshot direction_scope",
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }

        let wildcard_scope = snapshot.direction_scope.iter().any(|d| d == "*");
        if matches!(
            stage,
            ScopeCheckStage::RowDrilldown | ScopeCheckStage::WriteCommit
        ) && !wildcard_scope
            && abac.resource_direction_id.is_none()
        {
            return ContextBoundDecision::deny(
                "aifina.auth.direction_scope_unknown",
                ProblemDetails::from_code(
                    "aifina.auth.direction_scope_unknown",
                    "restricted scope requires an explicit target direction_id for row drilldown and write commit",
                ),
                ContextRecoveryAction::ReturnToOrgSelection,
            );
        }

        let decision = self.evaluate(snapshot, live_rv, ability_key, abac);
        match decision.effect {
            DecisionEffect::Allow => ContextBoundDecision {
                effect: DecisionEffect::Allow,
                reason_code: decision.reason_code,
                recovery: ContextRecoveryAction::Proceed,
                keep_previous_profile: false,
                obligations: decision.obligations,
                denial: None,
            },
            DecisionEffect::Deny => {
                let recovery = if decision.reason_code == "aifina.auth.direction_scope_unknown" {
                    ContextRecoveryAction::ReturnToOrgSelection
                } else {
                    ContextRecoveryAction::CancelWriteAndReRead
                };
                ContextBoundDecision {
                    effect: DecisionEffect::Deny,
                    reason_code: decision.reason_code,
                    recovery,
                    keep_previous_profile: true,
                    obligations: None,
                    denial: decision.denial,
                }
            }
        }
    }

    /// Prepares a write command bound to the current company, actor, persona, epochs, and scope.
    pub fn prepare_bound_command(
        &self,
        registry: &PersonaRoleRegistry,
        ctx: &TenantCtx,
        snapshot: &SubjectSnapshot,
        ability_key: &str,
        abac: AbacContext,
        now_secs: i64,
    ) -> Result<ContextBoundCommand, ContextBoundDecision> {
        let decision = self.evaluate_for_context(
            registry,
            ctx,
            snapshot,
            ScopeCheckStage::WriteCommit,
            ability_key,
            &abac,
            now_secs,
        );
        if decision.effect != DecisionEffect::Allow {
            return Err(decision);
        }
        Ok(ContextBoundCommand {
            org_id: snapshot.org_id.clone(),
            user_id: snapshot.user_id.clone(),
            active_persona: snapshot.active_persona,
            prepared_staff_epoch: ctx.staff_epoch,
            prepared_direction_scope: snapshot.direction_scope.clone(),
            prepared: PreparedAuthzCommand {
                ability_key: ability_key.to_owned(),
                prepared_rules_version: snapshot.rules_version,
                abac,
            },
        })
    }

    /// Re-verifies a [`ContextBoundCommand`] at write/commit time against the live server context
    /// and registry, rejecting any drift in organization, actor, role, epochs, expiry, or direction.
    #[must_use]
    pub fn verify_bound_command_at_commit(
        &self,
        registry: &PersonaRoleRegistry,
        bound: &ContextBoundCommand,
        current_ctx: &TenantCtx,
        fresh_snapshot: &SubjectSnapshot,
        now_secs: i64,
    ) -> ContextBoundDecision {
        if bound.org_id != current_ctx.org_id || bound.org_id != fresh_snapshot.org_id {
            return ContextBoundDecision::deny(
                "aifina.auth.org_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.org_mismatch",
                    format!(
                        "organization changed between read/prepare (`{}`) and commit (`{}`)",
                        bound.org_id, current_ctx.org_id
                    ),
                ),
                ContextRecoveryAction::ReturnToOrgSelection,
            );
        }
        if bound.user_id != current_ctx.actor_id.as_str() || bound.user_id != fresh_snapshot.user_id
        {
            return ContextBoundDecision::deny(
                "aifina.auth.context_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.context_mismatch",
                    "actor changed between read/prepare and commit",
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }
        if PersonaId::parse(&current_ctx.active_role_id) != Some(bound.active_persona)
            || fresh_snapshot.active_persona != bound.active_persona
        {
            return ContextBoundDecision::deny(
                "aifina.auth.context_mismatch",
                ProblemDetails::from_code(
                    "aifina.auth.context_mismatch",
                    format!(
                        "active persona changed between read/prepare (`{}`) and commit (`{}`)",
                        bound.active_persona.as_str(),
                        current_ctx.active_role_id
                    ),
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }
        if bound.prepared_staff_epoch != current_ctx.staff_epoch {
            return ContextBoundDecision::deny(
                "aifina.auth.staff_epoch_stale",
                ProblemDetails::from_code(
                    "aifina.auth.staff_epoch_stale",
                    format!(
                        "prepared staff_epoch {} != active {}",
                        bound.prepared_staff_epoch, current_ctx.staff_epoch
                    ),
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }
        if bound.prepared.prepared_rules_version != current_ctx.policy_epoch {
            return ContextBoundDecision::deny(
                "aifina.auth.policy_epoch_stale",
                ProblemDetails::from_code(
                    "aifina.auth.policy_epoch_stale",
                    format!(
                        "prepared rules_version {} != current policy_epoch {}",
                        bound.prepared.prepared_rules_version, current_ctx.policy_epoch
                    ),
                ),
                ContextRecoveryAction::CancelWriteAndReRead,
            );
        }

        let live_decision = self.evaluate_for_context(
            registry,
            current_ctx,
            fresh_snapshot,
            ScopeCheckStage::WriteCommit,
            &bound.prepared.ability_key,
            &bound.prepared.abac,
            now_secs,
        );
        if live_decision.effect != DecisionEffect::Allow {
            return live_decision;
        }

        let legacy_commit = self.verify_prepared_at_commit(
            &bound.prepared,
            fresh_snapshot,
            registry.rules_version(&current_ctx.org_id),
        );
        if legacy_commit.effect != DecisionEffect::Allow {
            return ContextBoundDecision {
                effect: DecisionEffect::Deny,
                reason_code: legacy_commit.reason_code,
                recovery: ContextRecoveryAction::CancelWriteAndReRead,
                keep_previous_profile: true,
                obligations: None,
                denial: legacy_commit.denial,
            };
        }
        live_decision
    }
}

/// Stage at which server-side direction and context checks are enforced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScopeCheckStage {
    /// Before aggregating a summary/report (e.g. owner report totals).
    BeforeAggregation,
    /// When drilling down from a summary row into a primary document.
    RowDrilldown,
    /// When preparing or committing a write operation.
    WriteCommit,
}

/// Safe recovery step returned when a context-bound authorization check fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextRecoveryAction {
    /// Operation is authorized and may proceed.
    Proceed,
    /// Unknown scope or org mismatch: stop query and return to company selection.
    ReturnToOrgSelection,
    /// Context/epoch/assignment changed or direction denied: cancel write and re-read in new context.
    CancelWriteAndReRead,
}

/// Context-bound authorization decision returned by [`Pdp::evaluate_for_context`] and
/// [`Pdp::verify_bound_command_at_commit`].
#[derive(Debug, Clone)]
pub struct ContextBoundDecision {
    /// Final effect (`Allow` or `Deny`).
    pub effect: DecisionEffect,
    /// Machine reason code.
    pub reason_code: &'static str,
    /// Required recovery action for the caller.
    pub recovery: ContextRecoveryAction,
    /// Whether the caller must retain the previously confirmed profile without switching.
    pub keep_previous_profile: bool,
    /// Obligations when allowed.
    pub obligations: Option<PdpObligations>,
    /// Problem details when denied.
    pub denial: Option<ProblemDetails>,
}

impl ContextBoundDecision {
    const fn deny(
        code: &'static str,
        denial: ProblemDetails,
        recovery: ContextRecoveryAction,
    ) -> Self {
        Self {
            effect: DecisionEffect::Deny,
            reason_code: code,
            recovery,
            keep_previous_profile: true,
            obligations: None,
            denial: Some(denial),
        }
    }
}

/// Prepared command bound to its full server context `(org_id, user_id, persona, epochs, scope)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextBoundCommand {
    /// Organization ID at prepare time.
    pub org_id: OrgId,
    /// User ID at prepare time.
    pub user_id: String,
    /// Active persona at prepare time.
    pub active_persona: PersonaId,
    /// Staff revocation epoch observed at prepare time.
    pub prepared_staff_epoch: u64,
    /// Direction scope observed at prepare time.
    pub prepared_direction_scope: Vec<String>,
    /// Underlying prepared command token (`ability_key`, `prepared_rules_version`, `abac`).
    pub prepared: PreparedAuthzCommand,
}

/// Parses `TenantCtx::visible_direction_ids` fail-closed.
///
/// Empty or malformed scopes are rejected with `aifina.auth.direction_scope_unknown`
/// (an empty scope never widens access to all directions).
pub fn parse_direction_scope(raw: &str) -> Result<Vec<String>, ProblemDetails> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.direction_scope_unknown",
            "visible_direction_ids is empty or unknown; stop query and select organization",
        ));
    }
    let mut out = Vec::new();
    for part in trimmed.split(',') {
        let token = part.trim();
        if token.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.direction_scope_unknown",
                format!("malformed visible_direction_ids `{raw}` contains empty direction entry"),
            ));
        }
        out.push(token.to_owned());
    }
    Ok(out)
}

pub use crate::snapshot_cache::ZeroTtlSnapshotCache;
