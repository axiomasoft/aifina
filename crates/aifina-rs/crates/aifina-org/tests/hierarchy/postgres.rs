use super::*;

#[tokio::test]
async fn postgres_hierarchy() -> Result<(), String> {
    let Hierarchy {
        ten_id,
        org_a,
        org_b,
        org_elim,
        actor_id,
        dir_root,
        dir_root_b,
        dir_child,
        dir_grandchild,
        dir_b_child,
        root_path,
        root_b_path,
        child_path,
        grandchild_path,
        pty_canonical,
        pty_conflict,
        link_old_id,
        link_new_id,
        link_overlap_id,
        alias_id,
        ..
    } = Hierarchy::new()?;
    let pg_inst = postgres_host::connections("aifina_org_test", "aifina_runtime_dev")?;
    let su_pool = connect_pg(&pg_inst.superuser_dsn).await?;
    apply_pg_statements(&su_pool, CLUSTER_INIT_SQL).await?;
    apply_pg_statements(
        &su_pool,
        "ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_runtime_dev';",
    )
    .await?;
    apply_pg_statements(&su_pool, PG19_BOOTSTRAP_SQL).await?;
    apply_pg_statements(
            &su_pool,
            "INSERT INTO public.ref_currency (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
             VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
             ON CONFLICT (code) DO NOTHING;",
        )
        .await?;
    apply_pg_statements(&su_pool, PG19_HIERARCHY_DDL).await?;
    apply_pg_statements(
            &su_pool,
            "CALL axioma.install_paired_force_rls('public', 'ref_direction', 'org_id', NULL, NULL, FALSE, TRUE, FALSE);",
        )
        .await?;

    let rt_pool = connect_pg(&pg_inst.runtime_dsn).await?;

    // Test Virtual Elimination constraint in PG 19
    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_elim.as_str(), actor_id).await?;
        let bad_elim = sqlx::query(
                "INSERT INTO public.core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, self_party_id, org_kind, tenant_account_id)
                 VALUES ($1, 1000, 'Bad Elim', 'jur_01J00000000000000000000001', 'RUB', 'pty_01J00000000000000000000001', 'VIRTUAL_ELIMINATION', $2)",
            )
            .bind(org_elim.as_str())
            .bind(ten_id.as_str())
            .execute(&mut *tx)
            .await;
        assert!(
            bad_elim.is_err(),
            "PG 19 must reject VIRTUAL_ELIMINATION with self_party_id"
        );
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // Insert Org A & Org B & valid Elim
    for (oid, kind, name) in [
        (org_a.as_str(), "LEGAL_ENTITY", "Org A"),
        (org_b.as_str(), "LEGAL_ENTITY", "Org B"),
        (org_elim.as_str(), "VIRTUAL_ELIMINATION", "Elim Entity"),
    ] {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), oid, actor_id).await?;
        sqlx::query(
                "INSERT INTO public.core_organization (id, created_at, name, country_jurisdiction_id, functional_currency, self_party_id, org_kind, tenant_account_id)
                 VALUES ($1, 1000, $2, 'jur_01J00000000000000000000001', 'RUB', NULL, $3, $4)",
            )
            .bind(oid)
            .bind(name)
            .bind(kind)
            .bind(ten_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Insert 3-level tree in PG 19: RootA -> Child -> Grandchild, plus RootB
    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
        sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, NULL, $3, 'RootA', 'root_a', '770101001', '45382000', TRUE, 1000)",
            )
            .bind(dir_root.as_str())
            .bind(org_a.as_str())
            .bind(&root_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, NULL, $3, 'RootB', 'root_b', '770101003', '45382000', TRUE, 1000)",
            )
            .bind(dir_root_b.as_str())
            .bind(org_a.as_str())
            .bind(&root_b_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, $3, $4, 'Child', 'child', '770101002', '45382000001', TRUE, 1000)",
            )
            .bind(dir_child.as_str())
            .bind(org_a.as_str())
            .bind(dir_root.as_str())
            .bind(&child_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, kpp, oktmo, is_active, created_at)
                 VALUES ($1, $2, $3, $4, 'Grandchild', 'grandchild', '770101004', '45382000002', TRUE, 1000)",
            )
            .bind(dir_grandchild.as_str())
            .bind(org_a.as_str())
            .bind(dir_child.as_str())
            .bind(&grandchild_path)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Cross-org parentage under Org B MUST fail
    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_b.as_str(), actor_id).await?;
        let cross = sqlx::query(
                "INSERT INTO public.ref_direction (id, org_id, parent_id, hierarchy_path, name, name_sort_key, is_active, created_at)
                 VALUES ($1, $2, $3, '/bad/', 'Cross', 'cross', TRUE, 1000)",
            )
            .bind(dir_b_child.as_str())
            .bind(org_b.as_str())
            .bind(dir_root.as_str())
            .execute(&mut *tx)
            .await;
        assert!(cross.is_err(), "PG 19 must reject cross-org parent_id");
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // Major 8: Moving `Child` under `RootB` in PG 19 MUST rebase BOTH `Child` and `Grandchild`!
    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
        sqlx::query("UPDATE public.ref_direction SET parent_id = $1 WHERE id = $2")
            .bind(dir_root_b.as_str())
            .bind(dir_child.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;

        let pg_child_path: String =
            sqlx::query_scalar("SELECT hierarchy_path FROM public.ref_direction WHERE id = $1")
                .bind(dir_child.as_str())
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        let pg_gc_path: String =
            sqlx::query_scalar("SELECT hierarchy_path FROM public.ref_direction WHERE id = $1")
                .bind(dir_grandchild.as_str())
                .fetch_one(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        let expected_moved_child = format!("{root_b_path}{}/", dir_child.as_str());
        let expected_moved_gc = format!("{expected_moved_child}{}/", dir_grandchild.as_str());
        assert_eq!(pg_child_path, expected_moved_child);
        assert_eq!(
            pg_gc_path, expected_moved_gc,
            "PG 19 moving parent MUST rebase descendant hierarchy_path automatically"
        );

        // Cycle move MUST be rejected
        let pg_cycle = sqlx::query("UPDATE public.ref_direction SET parent_id = $1 WHERE id = $2")
            .bind(dir_grandchild.as_str())
            .bind(dir_child.as_str())
            .execute(&mut *tx)
            .await;
        assert!(
            pg_cycle.is_err(),
            "PG 19 must reject moving direction under its own descendant"
        );
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // Verify ON DELETE RESTRICT and cleanup
    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
        let del_parent = sqlx::query("DELETE FROM public.ref_direction WHERE id = $1")
            .bind(dir_root.as_str())
            .execute(&mut *tx)
            .await;
        assert!(
            del_parent.is_err(),
            "PG 19 ON DELETE RESTRICT must block parent deletion"
        );
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
        for id in [
            dir_grandchild.as_str(),
            dir_child.as_str(),
            dir_root.as_str(),
            dir_root_b.as_str(),
        ] {
            sqlx::query("DELETE FROM public.ref_direction WHERE id = $1")
                .bind(id)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        }
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Temporal identity + merge alias lookup + Major 9 overlap rejection in PG 19
    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
        sqlx::query(
                "INSERT INTO public.ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', $3, 100, 200, $4, 100)",
            )
            .bind(link_old_id.as_str())
            .bind(org_a.as_str())
            .bind(pty_canonical.as_str())
            .bind(link_new_id.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
                "INSERT INTO public.ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-new', $3, 200, NULL, NULL, 200)",
            )
            .bind(link_new_id.as_str())
            .bind(org_a.as_str())
            .bind(pty_canonical.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
                "INSERT INTO public.ext_identity_alias (id, org_id, external_system, entity_kind, alias_external_id, canonical_link_id, canonical_internal_ulid, merged_at, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', $3, $4, 200, 200)",
            )
            .bind(alias_id.as_str())
            .bind(org_a.as_str())
            .bind(link_new_id.as_str())
            .bind(pty_canonical.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Major 9: Overlapping validity window in PG 19 MUST fail GiST EXCLUDE constraint!
    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
        let pg_overlap = sqlx::query(
                "INSERT INTO public.ext_identity_link (id, org_id, external_system, entity_kind, external_id, internal_ulid, valid_from, valid_to, superseded_by_link_id, created_at)
                 VALUES ($1, $2, 'FLEXCRM', 'counterparty', 'crm-uuid-old', $3, 150, 250, NULL, 150)",
            )
            .bind(link_overlap_id.as_str())
            .bind(org_a.as_str())
            .bind(pty_conflict.as_str())
            .execute(&mut *tx)
            .await;
        assert!(
            pg_overlap.is_err(),
            "PG 19 GiST EXCLUDE constraint must reject overlapping temporal validity windows"
        );
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    {
        let mut tx = rt_pool.begin().await.map_err(|e| e.to_string())?;
        set_pg_org_gucs(&mut tx, ten_id.as_str(), org_a.as_str(), actor_id).await?;
        let row = sqlx::query(
                "SELECT COALESCE(
                    (SELECT internal_ulid FROM public.ext_identity_link
                     WHERE org_id = $1 AND external_system = 'FLEXCRM' AND entity_kind = 'counterparty'
                       AND external_id = 'crm-uuid-old' AND valid_from <= $2 AND (valid_to IS NULL OR $2 < valid_to)),
                    (SELECT canonical_internal_ulid FROM public.ext_identity_alias
                     WHERE org_id = $1 AND external_system = 'FLEXCRM' AND entity_kind = 'counterparty'
                       AND alias_external_id = 'crm-uuid-old' AND $2 >= merged_at)
                 ) AS resolved",
            )
            .bind(org_a.as_str())
            .bind(250i64)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        let resolved_pg: String = row.get("resolved");
        assert_eq!(resolved_pg, pty_canonical.as_str());
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    Ok(())
}
