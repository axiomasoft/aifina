//! Thin product facade over [`erp_sdk_authz::role_store::GenericRoleRegistry`].

use std::collections::BTreeMap;

use aifina_core::{OrgId, ProblemDetails};
use erp_sdk_authz::role_store::{GenericRoleRegistry, RoleRegistryPolicy};
pub use erp_sdk_authz::role_store::{RoleAbilityGrant, RoleKind, UserRoleAssignment};
use serde::{Deserialize, Serialize};

use crate::ability_catalog::lookup_ability;
use crate::persona_registry::{EXTERNAL_AUDITOR_MAX_GRANT_SECS, PersonaId};
use crate::product_catalogs::AifinaAbilityCatalog;

struct SdkPersonaCatalog;

impl erp_sdk_authz::PersonaCatalog for SdkPersonaCatalog {
    fn personas(&self) -> Vec<erp_sdk_authz::spi::PersonaDescriptorSpec> {
        PersonaId::ALL
            .iter()
            .copied()
            .map(|p| {
                let spec = p.spec();
                erp_sdk_authz::spi::PersonaDescriptorSpec {
                    key: p.as_str(),
                    builtin_role_key: p.builtin_role_key(),
                    ui_density: spec.density,
                    ability_mask: erp_sdk_authz::ability::AbilityBitMask(spec.ability_mask.0),
                    read_only: spec.read_only,
                    is_access_admin: p.is_admin_role(),
                }
            })
            .collect()
    }
}

const AIFINA_ROLE_POLICY: RoleRegistryPolicy<'static> = RoleRegistryPolicy {
    bounded_read_only_persona: "external_auditor",
    bounded_read_only_max_secs: EXTERNAL_AUDITOR_MAX_GRANT_SECS,
    instance_admin_persona: "instance_admin",
    admin_forbidden_prefixes: &["bank."],
    admin_forbidden_keys: &["ledger.entry.post", "payroll.sensitive.read"],
};

fn remap_problem(mut pd: ProblemDetails) -> ProblemDetails {
    if let Some(rest) = pd.code.strip_prefix("axioma.") {
        pd.code = format!("aifina.{rest}");
    }
    pd
}

fn default_condition(persona_key: &str, ability_key: &str) -> Option<String> {
    if persona_key == "primary_accountant"
        && lookup_ability(ability_key).is_some_and(|a| a.amount_limit_required)
    {
        Some("amount_minor <= 50000000".to_owned())
    } else if persona_key == "chief_accountant"
        && lookup_ability(ability_key).is_some_and(|a| a.amount_limit_required)
    {
        Some("unlimited".to_owned())
    } else if persona_key == "warehouse_marketplace"
        && ability_key == "treasury.payment_request.create"
    {
        Some("created_by == subject".to_owned())
    } else {
        None
    }
}

fn role_from_sdk(r: &erp_sdk_authz::role_store::RoleRecord) -> RoleRecord {
    RoleRecord {
        id: r.id.clone(),
        org_id: r.org_id.clone(),
        key: r.key.clone(),
        kind: r.kind,
        title: r.title.clone(),
        cloned_from_role_id: r.cloned_from_role_id.clone(),
        default_persona: PersonaId::parse(&r.default_persona_key)
            .unwrap_or(PersonaId::PrimaryAccountant),
        abilities: r.abilities.clone(),
    }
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

/// Product registry of built-in and cloned custom roles, assignments, and `authz_rules_version`.
#[derive(Debug, Clone)]
pub struct PersonaRoleRegistry {
    inner: GenericRoleRegistry,
    roles: BTreeMap<String, RoleRecord>,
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
        let inner = GenericRoleRegistry::from_persona_catalog(
            &SdkPersonaCatalog,
            &AifinaAbilityCatalog,
            |key| {
                PersonaId::parse(key)
                    .map(|p| p.spec().title.to_owned())
                    .unwrap_or_else(|| key.to_owned())
            },
            default_condition,
        );
        let mut roles = BTreeMap::new();
        for persona in PersonaId::ALL {
            let role_key = persona.builtin_role_key();
            if let Some(sdk_role) = inner.get_role(role_key) {
                roles.insert(role_key.to_owned(), role_from_sdk(sdk_role));
            }
        }
        Self { inner, roles }
    }

    /// Returns the current monotonic `authz_rules_version` for `org_id` (starts at `1`).
    #[must_use]
    pub fn rules_version(&self, org_id: &OrgId) -> u64 {
        self.inner.rules_version(org_id)
    }

    /// Atomically bumps `authz_rules_version` for `org_id` (`0 TTL` cache invalidation).
    pub fn bump_rules_version(&mut self, org_id: &OrgId) -> u64 {
        self.inner.bump_rules_version(org_id)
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
        let sdk_cloned = self
            .inner
            .clone_role(source_role_id, org_id, new_key, title)
            .map_err(remap_problem)?;
        let cloned = role_from_sdk(&sdk_cloned);
        self.roles.insert(cloned.id.clone(), cloned.clone());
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
        let sdk_updated = self
            .inner
            .update_custom_role_abilities(
                &AifinaAbilityCatalog,
                &SdkPersonaCatalog,
                &AIFINA_ROLE_POLICY,
                role_id,
                org_id,
                abilities,
                sod_check,
            )
            .map_err(remap_problem)?;
        let updated = role_from_sdk(&sdk_updated);
        self.roles.insert(role_id.to_owned(), updated.clone());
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
        self.inner
            .grant_role_to_user(&AIFINA_ROLE_POLICY, assignment, sod_check)
            .map_err(remap_problem)
    }

    /// Returns `true` if an assignment with `(org_id, id)` is already loaded.
    #[must_use]
    pub fn has_assignment_id(&self, org_id: &OrgId, id: &str) -> bool {
        self.inner.has_assignment_id(org_id, id)
    }

    /// Revokes a user's role grant and bumps `authz_rules_version` atomically.
    pub fn revoke_user_role(&mut self, org_id: &OrgId, user_id: &str, role_id: &str) -> u64 {
        self.inner.revoke_user_role(org_id, user_id, role_id)
    }

    /// Returns active roles assigned to `user_id` in `org_id` at `now_secs`.
    #[must_use]
    pub fn active_user_roles(
        &self,
        org_id: &OrgId,
        user_id: &str,
        now_secs: i64,
    ) -> Vec<&RoleRecord> {
        self.inner
            .active_user_roles(org_id, user_id, now_secs)
            .into_iter()
            .filter_map(|r| self.roles.get(&r.id))
            .collect()
    }

    /// Returns the earliest timestamp strictly greater than `now_secs` at which any role assignment
    /// for `(org_id, user_id)` either expires (`valid_to_secs`) or activates (`valid_from_secs`).
    #[must_use]
    pub fn next_assignment_transition_secs(
        &self,
        org_id: &OrgId,
        user_id: &str,
        now_secs: i64,
    ) -> Option<i64> {
        self.inner
            .next_assignment_transition_secs(org_id, user_id, now_secs)
    }

    /// Returns allowed personas derived strictly from the user's active assigned roles.
    #[must_use]
    pub fn allowed_personas(&self, org_id: &OrgId, user_id: &str, now_secs: i64) -> Vec<PersonaId> {
        let mut set = std::collections::BTreeSet::new();
        for key in self.inner.allowed_persona_keys(org_id, user_id, now_secs) {
            if let Some(p) = PersonaId::parse(&key) {
                set.insert(p);
            }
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
        self.inner
            .activate_persona(org_id, user_id, target.as_str(), now_secs)
            .map_err(remap_problem)
    }

    /// Reads persisted `last_active_persona` if still valid among current assignments.
    #[must_use]
    pub fn last_active_persona(
        &self,
        org_id: &OrgId,
        user_id: &str,
        now_secs: i64,
    ) -> Option<PersonaId> {
        self.inner
            .last_active_persona(org_id, user_id, now_secs)
            .and_then(|k| PersonaId::parse(&k))
    }

    /// Verifies that `(org_id, user_id)` holds an active assignment mapping to `persona` at `now_secs`.
    pub fn verify_active_assignment(
        &self,
        org_id: &OrgId,
        user_id: &str,
        persona: PersonaId,
        now_secs: i64,
    ) -> Result<u64, ProblemDetails> {
        self.inner
            .verify_active_assignment(org_id, user_id, persona.as_str(), now_secs)
            .map_err(remap_problem)
    }

    /// Lists role definitions visible in either organization scope or installation scope.
    #[must_use]
    pub fn list_roles_for_scope(&self, org_id: &OrgId, instance_scope: bool) -> Vec<&RoleRecord> {
        self.inner
            .list_roles_for_scope(org_id, "instance_admin", instance_scope)
            .into_iter()
            .filter_map(|r| self.roles.get(&r.id))
            .collect()
    }

    /// Lists role assignments scoped strictly to `org_id` and separated between organization
    /// assignments and installation-admin assignments.
    #[must_use]
    pub fn list_assignments_for_scope(
        &self,
        org_id: &OrgId,
        instance_scope: bool,
    ) -> Vec<&UserRoleAssignment> {
        self.inner
            .list_assignments_for_scope(org_id, "instance_admin", instance_scope)
    }
}
