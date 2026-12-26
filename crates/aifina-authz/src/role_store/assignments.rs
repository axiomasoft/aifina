use super::*;

impl PersonaRoleRegistry {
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

    /// Returns `true` if an assignment with `(org_id, id)` is already loaded.
    #[must_use]
    pub fn has_assignment_id(&self, org_id: &OrgId, id: &str) -> bool {
        self.assignments
            .iter()
            .any(|a| &a.org_id == org_id && a.id == id)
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

    /// Verifies that `(org_id, user_id)` holds an active assignment mapping to `persona` at `now_secs`.
    /// Returns the live `authz_rules_version` for `org_id`, or fails closed with
    /// `aifina.auth.assignment_expired` when a prior assignment for `persona` has expired.
    pub fn verify_active_assignment(
        &self,
        org_id: &OrgId,
        user_id: &str,
        persona: PersonaId,
        now_secs: i64,
    ) -> Result<u64, ProblemDetails> {
        if self
            .allowed_personas(org_id, user_id, now_secs)
            .contains(&persona)
        {
            return Ok(self.rules_version(org_id));
        }

        let had_expired_grant = self.assignments.iter().any(|a| {
            &a.org_id == org_id
                && a.user_id == user_id
                && a.valid_to_secs.is_some_and(|exp| exp <= now_secs)
                && self
                    .roles
                    .get(&a.role_id)
                    .is_some_and(|role| role.default_persona == persona)
        });
        if had_expired_grant {
            return Err(ProblemDetails::from_code(
                "aifina.auth.assignment_expired",
                format!(
                    "assignment for persona `{}` in org `{org_id}` expired at or before {now_secs}",
                    persona.as_str()
                ),
            ));
        }

        Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            format!(
                "user `{user_id}` has no active assignment for persona `{}` in org `{org_id}`",
                persona.as_str()
            ),
        ))
    }

    /// Lists role definitions visible in either organization scope or installation scope.
    /// Organization scope never returns `instance_admin` or foreign custom roles; installation
    /// scope returns only `instance_admin`.
    #[must_use]
    pub fn list_roles_for_scope(&self, org_id: &OrgId, instance_scope: bool) -> Vec<&RoleRecord> {
        self.roles
            .values()
            .filter(|role| {
                if instance_scope {
                    role.default_persona == PersonaId::InstanceAdmin
                        && role.org_id.as_ref().is_none_or(|o| o == org_id)
                } else {
                    role.default_persona != PersonaId::InstanceAdmin
                        && role.org_id.as_ref().is_none_or(|o| o == org_id)
                }
            })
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
        self.assignments
            .iter()
            .filter(|a| {
                if &a.org_id != org_id {
                    return false;
                }
                let is_instance_role = self
                    .roles
                    .get(&a.role_id)
                    .is_some_and(|r| r.default_persona == PersonaId::InstanceAdmin);
                is_instance_role == instance_scope
            })
            .collect()
    }
}
