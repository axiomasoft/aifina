//! Synchronous Policy Decision Point (`Pdp::evaluate()` `<= 2 us`), `0 TTL` invalidation via
//! `authz_rules_version`, and RFC 8785 JCS `CanonicalDecisionTrace` (`Access 01 §3, §5–6`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorKind, DecisionRefId, OrgId, ProblemDetails, jcs_sha256_hex};
use serde::{Deserialize, Serialize};

use crate::ability_catalog::{AbilityBitMask, SensitivityLevel, WriteTier, lookup_ability};
pub use crate::boundary_abac::{
    AbacCondition, AbacContext, BoundaryFreePayloadValidator, FORBIDDEN_BOUNDARY_KEYS,
};
use crate::persona_registry::{PersonaId, PersonaRoleRegistry};

/// Authorization obligations emitted by `Pdp::evaluate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PdpObligations {
    /// Requires fresh `HumanActorProof` (`age <= 300s`).
    pub requires_mfa: bool,
    /// Requires synchronous WORM `authz_read_audit` in the same DB transaction (`Δ1`).
    pub audit_read: bool,
    /// Sensitivity classification of the evaluated ability.
    pub sensitivity: SensitivityLevel,
}

/// Decision effect (`Allow` or `Deny` — user roles never emit `Deny`; only system barriers do).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionEffect {
    /// Permitted (subject to returned obligations).
    Allow,
    /// Denied by system barrier or missing positive grant.
    Deny,
}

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
        if snapshot.active_persona == PersonaId::WarehouseMarketplace
            && (spec.write_tier > WriteTier::Tier0Read || abac.resource_direction_id.is_some())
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
}

pub use crate::snapshot_cache::ZeroTtlSnapshotCache;
