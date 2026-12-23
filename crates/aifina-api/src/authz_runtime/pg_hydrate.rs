//! PostgreSQL boot hydration of persisted `authz_user_role` assignments into [`AuthzRuntime`].

use super::*;
use aifina_store_pg::{
    PersistedUserRoleRow, PlacementRouter, TenantPrologueCtx, begin_read_tx,
    query_active_user_role_assignments_in_tx,
};

/// Inserts persisted PG role assignments into `registry`, skipping unknown roles and
/// already-loaded assignment IDs so repeated hydration is idempotent.
pub(crate) fn hydrate_assignments_into_registry(
    registry: &mut PersonaRoleRegistry,
    modes: &BTreeMap<String, SodGovernanceMode>,
    org_id: &OrgId,
    rows: Vec<PersistedUserRoleRow>,
) -> usize {
    let mut loaded = 0_usize;
    for row in rows {
        if registry.get_role(&row.role_key).is_none() {
            tracing::warn!(
                org_id = %org_id,
                assignment_id = %row.id,
                role_key = %row.role_key,
                "skipping persisted authz_user_role with unknown role key"
            );
            continue;
        }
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
            role_id: row.role_key.clone(),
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

    #[test]
    fn hydrate_assignments_is_idempotent_skips_unknown_roles_and_isolates_orgs() {
        let mut registry = PersonaRoleRegistry::with_seeded_builtins();
        let modes = BTreeMap::new();
        let org_a = OrgId::parse("org_01J00000000000000000000001").unwrap();
        let org_b = OrgId::parse("org_01J00000000000000000000002").unwrap();
        let rows = vec![
            PersistedUserRoleRow {
                id: "asn_01J00000000000000000000001".to_owned(),
                user_id: "usr_01J00000000000000000000001".to_owned(),
                role_key: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 1_000,
                valid_to_secs: None,
                granted_by: "usr_01J00000000000000000000099".to_owned(),
                grant_reason: "seed".to_owned(),
            },
            PersistedUserRoleRow {
                id: "asn_01J00000000000000000000002".to_owned(),
                user_id: "usr_01J00000000000000000000001".to_owned(),
                role_key: "builtin.nonexistent".to_owned(),
                valid_from_secs: 1_000,
                valid_to_secs: None,
                granted_by: "usr_01J00000000000000000000099".to_owned(),
                grant_reason: "unknown".to_owned(),
            },
        ];
        assert_eq!(
            hydrate_assignments_into_registry(&mut registry, &modes, &org_a, rows.clone()),
            1
        );
        // Repeating hydration must not duplicate the loaded assignment.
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
}
