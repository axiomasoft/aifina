//! PostgreSQL boot hydration of persisted `authz_user_role` assignments into [`AuthzRuntime`].

use super::*;
use aifina_authz::RoleKind;
use aifina_store_pg::{
    PersistedUserRoleRow, PlacementRouter, TenantPrologueCtx, begin_read_tx,
    query_active_user_role_assignments_in_tx,
};

/// Inserts persisted PG role assignments into `registry`, strictly verifying role origin,
/// owning organization, and non-ambiguity so an org-scoped role can never escalate to a
/// built-in definition with the same key. Repeated hydration is idempotent.
pub(crate) fn hydrate_assignments_into_registry(
    registry: &mut PersonaRoleRegistry,
    modes: &BTreeMap<String, SodGovernanceMode>,
    org_id: &OrgId,
    rows: Vec<PersistedUserRoleRow>,
) -> usize {
    let mut ids_by_scope_key: BTreeMap<(Option<String>, String), BTreeSet<String>> =
        BTreeMap::new();
    for row in &rows {
        ids_by_scope_key
            .entry((row.role_org_id.clone(), row.role_key.clone()))
            .or_default()
            .insert(row.role_id.clone());
    }

    let mut loaded = 0_usize;
    for row in rows {
        if row.role_ambiguous
            || ids_by_scope_key
                .get(&(row.role_org_id.clone(), row.role_key.clone()))
                .is_some_and(|ids| ids.len() > 1)
        {
            tracing::warn!(
                org_id = %org_id,
                assignment_id = %row.id,
                role_id = %row.role_id,
                role_key = %row.role_key,
                "skipping ambiguous persisted authz_user_role sharing (org_id, key)"
            );
            continue;
        }
        let resolved_role_id = match (row.role_org_id.as_deref(), row.role_kind.as_str()) {
            (None, kind) if kind.eq_ignore_ascii_case("builtin") => {
                match registry.get_role(&row.role_key) {
                    Some(role) if role.kind == RoleKind::Builtin && role.org_id.is_none() => {
                        row.role_key.clone()
                    }
                    _ => {
                        tracing::warn!(
                            org_id = %org_id,
                            assignment_id = %row.id,
                            role_id = %row.role_id,
                            role_key = %row.role_key,
                            "skipping persisted builtin authz_user_role with unknown or non-builtin key"
                        );
                        continue;
                    }
                }
            }
            (Some(role_org), _) if role_org == org_id.as_str() => {
                // Org-scoped roles MUST match by exact role_id and owning org, NEVER by key.
                match registry.get_role(&row.role_id) {
                    Some(role)
                        if role.kind == RoleKind::Custom
                            && role.org_id.as_ref() == Some(org_id) =>
                    {
                        row.role_id.clone()
                    }
                    _ => {
                        tracing::warn!(
                            org_id = %org_id,
                            assignment_id = %row.id,
                            role_id = %row.role_id,
                            role_key = %row.role_key,
                            "skipping persisted org-scoped authz_user_role without matching custom role definition"
                        );
                        continue;
                    }
                }
            }
            _ => {
                tracing::warn!(
                    org_id = %org_id,
                    assignment_id = %row.id,
                    role_id = %row.role_id,
                    role_org_id = ?row.role_org_id,
                    role_kind = %row.role_kind,
                    role_key = %row.role_key,
                    "skipping persisted authz_user_role with mismatched role origin or org"
                );
                continue;
            }
        };
        if registry.has_assignment_id(org_id, &row.id) {
            continue;
        }
        let mode = modes
            .get(org_id.as_str())
            .copied()
            .unwrap_or(SodGovernanceMode::ControlledMatrix);
        let assignment = UserRoleAssignment {
            id: row.id.clone(),
            org_id: org_id.clone(),
            user_id: row.user_id.clone(),
            role_id: resolved_role_id,
            valid_from_secs: row.valid_from_secs,
            valid_to_secs: row.valid_to_secs,
            granted_by: row.granted_by,
            grant_reason: row.grant_reason,
        };
        match registry.grant_role_to_user(assignment, |union_keys| {
            AdaptiveSodEngine::check_static_role_union(mode, union_keys).map(|_| ())
        }) {
            Ok(_) => loaded += 1,
            Err(err) => {
                tracing::warn!(
                    org_id = %org_id,
                    assignment_id = %row.id,
                    user_id = %row.user_id,
                    role_key = %row.role_key,
                    code = %err.code,
                    "skipping invalid persisted authz_user_role during boot hydration"
                );
            }
        }
    }
    loaded
}

/// Loads active `public.authz_user_role` rows for every hosted org on `pod_id` (or all CP orgs
/// when `pod_id` is `None`) under the standard 8-GUC read-only `TenantTx` and paired `FORCE RLS`.
pub async fn hydrate_authz_from_pg(
    authz: &AuthzRuntime,
    router: &PlacementRouter,
    pod_id: Option<&str>,
) -> Result<usize, ProblemDetails> {
    let orgs = router
        .list_placed_orgs(pod_id)
        .await
        .map_err(|e| e.to_problem_details())?;
    let service_actor = ActorId::from_parts(1_700_000_000_000, 0, 1);
    let mut total_loaded = 0_usize;

    for (tenant_raw, org_raw, placement_epoch) in orgs {
        let org_id = OrgId::parse(&org_raw).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.sys.fenced_reconciliation",
                format!("invalid CP org_id `{org_raw}` during authz hydration: {e}"),
            )
        })?;
        let route = router
            .resolve(org_id.as_str())
            .await
            .map_err(|e| e.to_problem_details())?;
        let Some(pool) = router.rw_pool_for_pod(&route.pod_id) else {
            return Err(ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                format!(
                    "missing PG pool for pod `{}` during authz hydration",
                    route.pod_id
                ),
            ));
        };
        let prologue_ctx = TenantPrologueCtx {
            tenant_id: tenant_raw,
            org_id: org_raw.clone(),
            actor_id: service_actor.to_string(),
            active_persona: "sys.worker".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            sandbox: false,
            placement_epoch: route.placement_epoch.max(placement_epoch),
        };
        prologue_ctx
            .validate()
            .map_err(|e| e.to_problem_details())?;
        let mut tx = begin_read_tx(&pool, &prologue_ctx)
            .await
            .map_err(|e| e.to_problem_details())?;
        let parsed = query_active_user_role_assignments_in_tx(&mut tx, &org_raw)
            .await
            .map_err(|e| e.to_problem_details())?;
        tx.commit().await.map_err(|e| e.to_problem_details())?;

        let loaded = authz.with_lock(|st| {
            Ok(hydrate_assignments_into_registry(
                &mut st.registry,
                &st.governance_modes,
                &org_id,
                parsed,
            ))
        })?;
        total_loaded += loaded;
    }

    Ok(total_loaded)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        id: &str,
        user_id: &str,
        role_id: &str,
        role_org_id: Option<&str>,
        role_kind: &str,
        role_key: &str,
        role_ambiguous: bool,
    ) -> PersistedUserRoleRow {
        PersistedUserRoleRow {
            id: id.to_owned(),
            user_id: user_id.to_owned(),
            role_id: role_id.to_owned(),
            role_org_id: role_org_id.map(str::to_owned),
            role_kind: role_kind.to_owned(),
            role_key: role_key.to_owned(),
            role_ambiguous,
            valid_from_secs: 1_000,
            valid_to_secs: None,
            granted_by: "usr_01J00000000000000000000099".to_owned(),
            grant_reason: "seed".to_owned(),
        }
    }

    #[test]
    fn hydrate_assignments_is_idempotent_skips_unknown_roles_and_isolates_orgs() {
        let mut registry = PersonaRoleRegistry::with_seeded_builtins();
        let modes = BTreeMap::new();
        let org_a = OrgId::parse("org_01J00000000000000000000001").unwrap();
        let org_b = OrgId::parse("org_01J00000000000000000000002").unwrap();
        let rows = vec![
            row(
                "asn_01J00000000000000000000001",
                "usr_01J00000000000000000000001",
                "rol_01J00000000000000000000001",
                None,
                "builtin",
                "builtin.chief_accountant",
                false,
            ),
            row(
                "asn_01J00000000000000000000002",
                "usr_01J00000000000000000000001",
                "rol_01J00000000000000000000002",
                None,
                "builtin",
                "builtin.nonexistent",
                false,
            ),
        ];
        assert_eq!(
            hydrate_assignments_into_registry(&mut registry, &modes, &org_a, rows.clone()),
            1
        );
        assert_eq!(
            hydrate_assignments_into_registry(&mut registry, &modes, &org_a, rows),
            0
        );
        assert_eq!(
            registry
                .allowed_personas(&org_a, "usr_01J00000000000000000000001", 2_000)
                .len(),
            1
        );
        assert!(
            registry
                .allowed_personas(&org_b, "usr_01J00000000000000000000001", 2_000)
                .is_empty()
        );
    }

    #[test]
    fn hydrate_rejects_org_role_colliding_with_builtin_key_and_ambiguous_or_cross_org_rows() {
        let mut registry = PersonaRoleRegistry::with_seeded_builtins();
        let modes = BTreeMap::new();
        let org_a = OrgId::parse("org_01J00000000000000000000001").unwrap();
        let org_b = OrgId::parse("org_01J00000000000000000000002").unwrap();
        let rows = vec![
            // Org-scoped role reusing builtin key must NEVER escalate to builtin.chief_accountant.
            row(
                "asn_01J00000000000000000000011",
                "usr_01J00000000000000000000011",
                "rol_01J00000000000000000000011",
                Some(org_a.as_str()),
                "builtin",
                "builtin.chief_accountant",
                false,
            ),
            // Global role marked custom must NOT match built-in definition.
            row(
                "asn_01J00000000000000000000012",
                "usr_01J00000000000000000000012",
                "rol_01J00000000000000000000012",
                None,
                "custom",
                "builtin.chief_accountant",
                false,
            ),
            // Cross-org role must be rejected.
            row(
                "asn_01J00000000000000000000013",
                "usr_01J00000000000000000000013",
                "rol_01J00000000000000000000013",
                Some(org_b.as_str()),
                "custom",
                "builtin.chief_accountant",
                false,
            ),
            // SQL-flagged ambiguous definition must be rejected.
            row(
                "asn_01J00000000000000000000014",
                "usr_01J00000000000000000000014",
                "rol_01J00000000000000000000014",
                None,
                "builtin",
                "builtin.owner",
                true,
            ),
        ];
        assert_eq!(
            hydrate_assignments_into_registry(&mut registry, &modes, &org_a, rows),
            0
        );
        // Two distinct role_ids sharing (None, builtin.chief_accountant) in the same batch must both be rejected.
        let dup_batch = vec![
            row(
                "asn_01J00000000000000000000021",
                "usr_01J00000000000000000000021",
                "rol_01J00000000000000000000021",
                None,
                "builtin",
                "builtin.chief_accountant",
                false,
            ),
            row(
                "asn_01J00000000000000000000022",
                "usr_01J00000000000000000000022",
                "rol_01J00000000000000000000022",
                None,
                "builtin",
                "builtin.chief_accountant",
                false,
            ),
        ];
        assert_eq!(
            hydrate_assignments_into_registry(&mut registry, &modes, &org_a, dup_batch),
            0
        );
        for suffix in ["11", "12", "13", "14", "21", "22"] {
            let uid = format!("usr_01J000000000000000000000{suffix}");
            assert!(registry.allowed_personas(&org_a, &uid, 2_000).is_empty());
        }
    }
}
