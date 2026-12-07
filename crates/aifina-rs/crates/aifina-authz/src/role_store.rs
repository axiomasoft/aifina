//! Role cloning (`cloned_from_role_id`), user role assignments, `external_auditor <= 90d`
//! enforcement, and atomic `authz_rules_version` invalidation (`Access 01 §6`).

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{OrgId, PrefixedUlid, ProblemDetails, ProblemViolation};
use serde::{Deserialize, Serialize};

use crate::ability_catalog::{WriteTier, lookup_ability};
use crate::persona_registry::{EXTERNAL_AUDITOR_MAX_GRANT_SECS, PersonaId};

/// Role origin (`builtin` immutable vs `custom` tenant-cloned).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoleKind {
    /// Platform built-in immutable role (`org_id = None`).
    Builtin,
    /// Tenant-cloned role (`cloned_from_role_id = Some(...)`).
    Custom,
}

/// Positive ability binding in `authz_role_ability` (0 negative rules).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleAbilityGrant {
    /// Canonical ability key.
    pub ability_key: String,
    /// Typed ABAC constraint expression (`"unlimited"`, `"amount_minor <= 50000000"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition_axf: Option<String>,
}

/// Role definition in `authz_role`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoleRecord {
    /// Role ID (`rol_...` or `builtin.*`).
    pub id: String,
    /// `None` for built-in roles, `Some(org_id)` for custom roles.
    pub org_id: Option<OrgId>,
    /// Unique key within org (`builtin.accountant`, `custom.ap_limited`, ...).
    pub key: String,
    /// `Builtin` or `Custom`.
    pub kind: RoleKind,
    /// Display title.
    pub title: String,
    /// Source role ID when cloned (`Access 01 §6.2`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloned_from_role_id: Option<String>,
    /// Default shell persona mapped to this role.
    pub default_persona: PersonaId,
    /// Positive ability grants with optional ABAC conditions.
    pub abilities: Vec<RoleAbilityGrant>,
}

/// User-to-role assignment in `authz_user_role`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserRoleAssignment {
    /// Assignment ID.
    pub id: String,
    /// Organization ID.
    pub org_id: OrgId,
    /// User ID (`usr_...`).
    pub user_id: String,
    /// Role ID.
    pub role_id: String,
    /// Start timestamp (Unix epoch seconds).
    pub valid_from_secs: i64,
    /// Mandatory expiry for `external_auditor` (`<= 90 days`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid_to_secs: Option<i64>,
    /// Grantor actor ID.
    pub granted_by: String,
    /// Grant reason.
    pub grant_reason: String,
}

/// Pure in-memory registry of built-in and cloned custom roles, assignments, and `authz_rules_version`.
#[derive(Debug, Clone)]
pub struct PersonaRoleRegistry {
    roles: BTreeMap<String, RoleRecord>,
    assignments: Vec<UserRoleAssignment>,
    last_active_personas: BTreeMap<(String, String), PersonaId>,
    rules_versions: BTreeMap<String, u64>,
}

impl Default for PersonaRoleRegistry {
    fn default() -> Self {
        Self::with_seeded_builtins()
    }
}

impl PersonaRoleRegistry {
    /// Creates a registry seeded with all 10 built-in roles (8 business personas + 2 admin roles).
    #[must_use]
    pub fn with_seeded_builtins() -> Self {
        let mut roles = BTreeMap::new();
        for persona in PersonaId::ALL {
            let spec = persona.spec();
            let mut abilities = Vec::new();
            for key in spec.ability_mask.to_sorted_keys() {
                let condition_axf = if persona == PersonaId::PrimaryAccountant
                    && lookup_ability(key).is_some_and(|a| a.amount_limit_required)
                {
                    Some("amount_minor <= 50000000".to_owned())
                } else if persona == PersonaId::ChiefAccountant
                    && lookup_ability(key).is_some_and(|a| a.amount_limit_required)
                {
                    Some("unlimited".to_owned())
                } else if persona == PersonaId::WarehouseMarketplace
                    && key == "treasury.payment_request.create"
                {
                    Some("created_by == subject".to_owned())
                } else {
                    None
                };
                abilities.push(RoleAbilityGrant {
                    ability_key: key.to_owned(),
                    condition_axf,
                });
            }
            let role_key = persona.builtin_role_key().to_owned();
            roles.insert(
                role_key.clone(),
                RoleRecord {
                    id: role_key.clone(),
                    org_id: None,
                    key: role_key,
                    kind: RoleKind::Builtin,
                    title: spec.title.to_owned(),
                    cloned_from_role_id: None,
                    default_persona: persona,
                    abilities,
                },
            );
        }
        Self {
            roles,
            assignments: Vec::new(),
            last_active_personas: BTreeMap::new(),
            rules_versions: BTreeMap::new(),
        }
    }

    /// Returns the current monotonic `authz_rules_version` for `org_id` (starts at `1`).
    #[must_use]
    pub fn rules_version(&self, org_id: &OrgId) -> u64 {
        self.rules_versions
            .get(org_id.as_str())
            .copied()
            .unwrap_or(1)
    }

    /// Atomically bumps `authz_rules_version` for `org_id` (`0 TTL` cache invalidation).
    pub fn bump_rules_version(&mut self, org_id: &OrgId) -> u64 {
        let entry = self
            .rules_versions
            .entry(org_id.as_str().to_owned())
            .or_insert(1);
        *entry = entry.saturating_add(1);
        *entry
    }

    /// Looks up a role by ID or key.
    #[must_use]
    pub fn get_role(&self, role_id: &str) -> Option<&RoleRecord> {
        self.roles.get(role_id)
    }

    /// Clones a built-in or custom role into a new mutable custom role (`cloned_from_role_id`),
    /// bumping `authz_rules_version`.
    pub fn clone_role(
        &mut self,
        source_role_id: &str,
        org_id: &OrgId,
        new_key: &str,
        title: &str,
    ) -> Result<RoleRecord, ProblemDetails> {
        let source = self.roles.get(source_role_id).cloned().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("source role `{source_role_id}` not found"),
            )
        })?;
        let new_id = PrefixedUlid::generate("rol")
            .map_or_else(|_| format!("rol_{new_key}"), |u| u.to_string());
        let cloned = RoleRecord {
            id: new_id.clone(),
            org_id: Some(org_id.clone()),
            key: new_key.to_owned(),
            kind: RoleKind::Custom,
            title: title.to_owned(),
            cloned_from_role_id: Some(source.id),
            default_persona: source.default_persona,
            abilities: source.abilities,
        };
        self.roles.insert(new_id, cloned.clone());
        self.bump_rules_version(org_id);
        Ok(cloned)
    }

    /// Updates abilities on a custom role (built-in roles are immutable -> `409`) and bumps
    /// `authz_rules_version`. Evaluates `sod_check` over both the role and `∪ abilities(user)`.
    pub fn update_custom_role_abilities<F>(
        &mut self,
        role_id: &str,
        org_id: &OrgId,
        abilities: Vec<RoleAbilityGrant>,
        sod_check: F,
    ) -> Result<RoleRecord, ProblemDetails>
    where
        F: Fn(&[String]) -> Result<(), ProblemDetails>,
    {
        let existing = self.roles.get(role_id).cloned().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("role `{role_id}` not found"),
            )
        })?;
        if existing.kind == RoleKind::Builtin {
            return Err(ProblemDetails::from_code(
                "aifina.conflict.revision_mismatch",
                format!("builtin role `{role_id}` is immutable; clone it first"),
            ));
        }
        if existing.org_id.as_ref() != Some(org_id) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "custom role belongs to a different organization",
            ));
        }
        for g in &abilities {
            let spec = lookup_ability(&g.ability_key).ok_or_else(|| {
                ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!("unknown ability key `{}`", g.ability_key),
                )
            })?;
            if existing.default_persona == PersonaId::ExternalAuditor
                && spec.write_tier > WriteTier::Tier0Read
            {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.permission_denied",
                    format!(
                        "external_auditor role cannot hold write ability `{}`",
                        g.ability_key
                    ),
                ));
            }
            if existing.default_persona.is_admin_role()
                && (spec.key == "ledger.entry.post"
                    || spec.key.starts_with("bank.")
                    || spec.key == "payroll.sensitive.read")
            {
                return Err(ProblemDetails::from_code(
                    "aifina.auth.sod_conflict",
                    format!("SOD-05 forbids admin role from holding `{}`", g.ability_key),
                )
                .with_status(409));
            }
        }
        let ability_keys: Vec<String> = abilities.iter().map(|a| a.ability_key.clone()).collect();
        sod_check(&ability_keys)?;

        let affected_users: BTreeSet<String> = self
            .assignments
            .iter()
            .filter(|a| &a.org_id == org_id && a.role_id == role_id)
            .map(|a| a.user_id.clone())
            .collect();
        for user_id in affected_users {
            let mut union_keys: BTreeSet<String> = ability_keys.iter().cloned().collect();
            for assign in &self.assignments {
                if &assign.org_id == org_id
                    && assign.user_id == user_id
                    && assign.role_id != role_id
                    && let Some(r) = self.roles.get(&assign.role_id)
                {
                    for g in &r.abilities {
                        union_keys.insert(g.ability_key.clone());
                    }
                }
            }
            let union_vec: Vec<String> = union_keys.into_iter().collect();
            sod_check(&union_vec)?;
        }

        let mut updated = existing;
        updated.abilities = abilities;
        self.roles.insert(role_id.to_owned(), updated.clone());
        self.bump_rules_version(org_id);
        Ok(updated)
    }

    /// Grants a role to `user_id` in `org_id`, enforcing `external_auditor` expiry `<= 90` days,
    /// running `sod_check` over `∪ abilities(user)`, and bumping `authz_rules_version`.
    pub fn grant_role_to_user<F>(
        &mut self,
        assignment: UserRoleAssignment,
        sod_check: F,
    ) -> Result<u64, ProblemDetails>
    where
        F: FnOnce(&[String]) -> Result<(), ProblemDetails>,
    {
        let role = self.roles.get(&assignment.role_id).ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.resource.not_found",
                format!("role `{}` not found", assignment.role_id),
            )
        })?;
        if let Some(role_org) = &role.org_id
            && role_org != &assignment.org_id
        {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                "cannot grant custom role across organizations",
            ));
        }

        if role.default_persona == PersonaId::ExternalAuditor {
            let Some(valid_to) = assignment.valid_to_secs else {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    "external_auditor grant MUST specify expires_at (valid_to_secs <= 90 days)",
                )
                .with_violations(vec![ProblemViolation {
                    field: "validToSecs".to_owned(),
                    code: "auditor_expiry_required".to_owned(),
                    message: "external_auditor access must expire within 90 days".to_owned(),
                }]));
            };
            let span = valid_to.saturating_sub(assignment.valid_from_secs);
            if span <= 0 || span > EXTERNAL_AUDITOR_MAX_GRANT_SECS {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!(
                        "external_auditor grant duration {span}s exceeds 90-day ceiling ({EXTERNAL_AUDITOR_MAX_GRANT_SECS}s)"
                    ),
                ));
            }
        }

        let mut union_keys: BTreeSet<String> = role
            .abilities
            .iter()
            .map(|a| a.ability_key.clone())
            .collect();
        let mut has_existing = false;
        for existing in &self.assignments {
            if existing.org_id == assignment.org_id
                && existing.user_id == assignment.user_id
                && existing
                    .valid_to_secs
                    .is_none_or(|t| t > assignment.valid_from_secs)
                && let Some(r) = self.roles.get(&existing.role_id)
            {
                has_existing = true;
                for g in &r.abilities {
                    union_keys.insert(g.ability_key.clone());
                }
            }
        }
        // Single canonical built-in roles (e.g. Owner, CFO) are always individually assignable;
        // check static toxic union across any multi-role union or custom clone-edit.
        if role.kind == RoleKind::Custom || has_existing {
            let union_vec: Vec<String> = union_keys.into_iter().collect();
            sod_check(&union_vec)?;
        }

        let org_id = assignment.org_id.clone();
        self.assignments.push(assignment);
        Ok(self.bump_rules_version(&org_id))
    }

    /// Revokes a user's role grant and bumps `authz_rules_version` atomically.
    pub fn revoke_user_role(&mut self, org_id: &OrgId, user_id: &str, role_id: &str) -> u64 {
        self.assignments
            .retain(|a| !(&a.org_id == org_id && a.user_id == user_id && a.role_id == role_id));
        self.bump_rules_version(org_id)
    }

    /// Returns active roles assigned to `user_id` in `org_id` at `now_secs`.
    #[must_use]
    pub fn active_user_roles(
        &self,
        org_id: &OrgId,
        user_id: &str,
        now_secs: i64,
    ) -> Vec<&RoleRecord> {
        self.assignments
            .iter()
            .filter(|a| {
                &a.org_id == org_id
                    && a.user_id == user_id
                    && a.valid_from_secs <= now_secs
                    && a.valid_to_secs.is_none_or(|exp| exp > now_secs)
            })
            .filter_map(|a| self.roles.get(&a.role_id))
            .collect()
    }

    /// Returns the earliest timestamp strictly greater than `now_secs` at which any role assignment
    /// for `(org_id, user_id)` either expires (`valid_to_secs`) or activates (`valid_from_secs`).
    /// Used by `ZeroTtlSnapshotCache` so warm snapshots NEVER outlive `valid_to` (e.g. 90d auditor ceiling).
    #[must_use]
    pub fn next_assignment_transition_secs(
        &self,
        org_id: &OrgId,
        user_id: &str,
        now_secs: i64,
    ) -> Option<i64> {
        let mut earliest: Option<i64> = None;
        for a in &self.assignments {
            if &a.org_id != org_id || a.user_id != user_id {
                continue;
            }
            if a.valid_from_secs > now_secs {
                earliest = Some(earliest.map_or(a.valid_from_secs, |e| e.min(a.valid_from_secs)));
            }
            if let Some(exp) = a.valid_to_secs
                && exp > now_secs
            {
                earliest = Some(earliest.map_or(exp, |e| e.min(exp)));
            }
        }
        earliest
    }

    /// Returns allowed personas derived strictly from the user's active assigned roles.
    #[must_use]
    pub fn allowed_personas(&self, org_id: &OrgId, user_id: &str, now_secs: i64) -> Vec<PersonaId> {
        let mut set = BTreeSet::new();
        for role in self.active_user_roles(org_id, user_id, now_secs) {
            set.insert(role.default_persona);
        }
        set.into_iter().collect()
    }

    /// Persists `core_membership.last_active_persona` after verifying `target` is permitted.
    pub fn activate_persona(
        &mut self,
        org_id: &OrgId,
        user_id: &str,
        target: PersonaId,
        now_secs: i64,
    ) -> Result<(), ProblemDetails> {
        let allowed = self.allowed_personas(org_id, user_id, now_secs);
        if !allowed.contains(&target) {
            return Err(ProblemDetails::from_code(
                "aifina.auth.permission_denied",
                format!(
                    "persona `{}` is not permitted by assigned roles for user `{user_id}`",
                    target.as_str()
                ),
            ));
        }
        self.last_active_personas
            .insert((org_id.as_str().to_owned(), user_id.to_owned()), target);
        Ok(())
    }

    /// Reads persisted `last_active_persona` if still valid among current assignments.
    #[must_use]
    pub fn last_active_persona(
        &self,
        org_id: &OrgId,
        user_id: &str,
        now_secs: i64,
    ) -> Option<PersonaId> {
        let allowed = self.allowed_personas(org_id, user_id, now_secs);
        let saved = self
            .last_active_personas
            .get(&(org_id.as_str().to_owned(), user_id.to_owned()))
            .copied()?;
        allowed.contains(&saved).then_some(saved)
    }
}
