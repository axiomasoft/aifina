use super::*;

pub(super) struct VerifyMovedPlacementContext<'a> {
    pub(super) state: &'a aifina_api::ApiState,
    pub(super) su: &'a sqlx::PgPool,
    pub(super) cp_pool: &'a sqlx::PgPool,
    pub(super) org: &'a OrgId,
    pub(super) ten: &'a TenantId,
    pub(super) origin_lin: &'a str,
    pub(super) active_lin_a: &'a str,
    pub(super) addr: std::net::SocketAddr,
    pub(super) bearer: &'a str,
}

pub(super) async fn verify_moved_placement(
    ctx: VerifyMovedPlacementContext<'_>,
) -> Result<(), String> {
    let VerifyMovedPlacementContext {
        state,
        su,
        cp_pool,
        org,
        ten,
        origin_lin,
        active_lin_a,
        addr,
        bearer,
    } = ctx;
    // 5. B5 Round-3 regression: org ALREADY passed boot verification on `pod_1` (epoch 1).
    //    Now move placement to `pod_2` (epoch 2), where `pod_2` is an unchecked restored DB
    //    locally claiming `reconciliation_status = 'CLEAN', fenced_read_only = FALSE` with stale
    //    lineage/writer_epoch. Cached verification for `(org, pod_1, 1)` MUST NOT carry over to
    //    `(org, pod_2, 2)` — HTTP mutation MUST trigger fresh external-anchor verification, return
    //    `423 LOCKED` (`aifina.sys.fenced_reconciliation`), quarantine `pod_2`, and commit ZERO writes!
    assert!(
        state.is_org_boot_verified(org.as_str(), "pod_1", 1),
        "pod_1 at epoch 1 must be cached as boot-verified after DR promotion"
    );
    assert!(
        !state.is_org_boot_verified(org.as_str(), "pod_2", 2),
        "B5: pod_2 at epoch 2 MUST NOT inherit pod_1 boot verification"
    );

    let (restored, su_pod2) = authority_database("aifina_pitr_pod2", false).await?;
    {
        let mut tx = su_pod2.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.core_organization
             (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
             VALUES ($1, 1000, 'PITR Org Restored Pod2', 'ZZ', 'USD', 'LEGAL_ENTITY', $2, 2, 'ACTIVE', '{}')",
        )
        .bind(org.as_str())
        .bind(ten.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.sys_org_local_epoch (org_id, active_epoch, write_fenced, cdc_capture_on, updated_at)
             VALUES ($1, 2, FALSE, FALSE, 1000)",
        )
        .bind(org.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        // Restored DB locally reports `CLEAN` + `fenced_read_only = FALSE`, but has STALE lineage & epoch 1!
        sqlx::query(
            "INSERT INTO public.sys_runtime_lineage
             (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
             VALUES ($1, $2, $3, 1, 2, '0', FALSE, 'CLEAN', 1000)",
        )
        .bind(org.as_str())
        .bind(origin_lin)
        .bind(active_lin_a)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let rw_pod2 = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: restored.dsn("aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    if let Some(ref router) = state.placement_router {
        router.register_pod_pools("pod_2", rw_pod2.clone(), rw_pod2);
    }

    // Fence pod_1 and move CP placement from pod_1 (epoch 1) -> pod_2 (epoch 2) WITHOUT clearing L1 cache first!
    {
        let mut tx = su.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.core_organization SET write_fence_state = 'MOVED_READ_ONLY' WHERE id = $1")
            .bind(org.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.sys_org_local_epoch SET write_fenced = TRUE WHERE org_id = $1")
            .bind(org.as_str())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }
    let moved_ep: i64 = sqlx::query_scalar(
        "SELECT aifina_cp.cp_cas_placement($1, 1, 'pod_2', 'aifina_pitr_pod2', 'ACTIVE')",
    )
    .bind(org.as_str())
    .fetch_one(cp_pool)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(moved_ep, 2);

    // Send ordinary HTTP mutation: MUST NOT trust pod_1's cached verification for pod_2!
    let (st_pod2_423, body_pod2_423) = send_http(
        addr,
        Method::POST,
        "/api/v1/metadata/commands/org.direction.create",
        bearer,
        &[("Idempotency-Key", "idem-unchecked-pod2-must-fail-1")],
        Some(json!({ "id": "dir_01J00000000000000000000001", "name": "Recovered writer" })),
    )
    .await?;
    assert_eq!(
        st_pod2_423,
        StatusCode::LOCKED,
        "B5: moving from verified pod_1 to unchecked restored pod_2 MUST return 423 LOCKED, got {st_pod2_423}: {body_pod2_423}"
    );
    assert_eq!(
        body_pod2_423.get("code").and_then(|v| v.as_str()),
        Some("aifina.sys.fenced_reconciliation")
    );

    // Verify ZERO receipts were written to pod_2 AND pod_2 was quarantined in sys_runtime_lineage!
    let pod2_receipts: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.cmd_receipt WHERE org_id = $1")
            .bind(org.as_str())
            .fetch_one(&su_pod2)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        pod2_receipts, 0,
        "B5: ZERO writes may commit on unchecked restored pod_2"
    );
    let (pod2_fenced, pod2_status): (bool, String) = sqlx::query_as(
        "SELECT fenced_read_only, reconciliation_status FROM public.sys_runtime_lineage WHERE org_id = $1",
    )
    .bind(org.as_str())
    .fetch_one(&su_pod2)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        pod2_fenced && pod2_status != "CLEAN",
        "B5: fresh external-anchor boot check MUST quarantine unchecked restored pod_2 (got fenced={pod2_fenced}, status={pod2_status})"
    );
    Ok(())
}
