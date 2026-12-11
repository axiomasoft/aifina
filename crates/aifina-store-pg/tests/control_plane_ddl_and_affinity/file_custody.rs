use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pg_file_custody_shared_worm_range_and_rls_isolation() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;
    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_runtime", "aifina_runtime_dev"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 2_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx_a = make_ctx(1, 306);
    let ctx_b = make_ctx(1, 307);
    for oid in [ctx_a.org_id.as_str(), ctx_b.org_id.as_str()] {
        sqlx::query(
            "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency, placement_epoch, write_fence_state)
             VALUES ($1, 1000, 'Custody Org', 'jur_01J00000000000000000000001', 'RUB', 1, 'ACTIVE')
             ON CONFLICT (id) DO NOTHING",
        )
        .bind(oid)
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;
    }

    let make_custody = || {
        let router = Arc::new(PlacementRouter::new_empty());
        for oid in [ctx_a.org_id.as_str(), ctx_b.org_id.as_str()] {
            router.seed_l1_route(PodRoute {
                org_id: oid.to_owned(),
                pod_id: "pod_custody_test".to_owned(),
                tier_kind: PodTierKind::SharedPod,
                db_name: pg.db_name.clone(),
                placement_epoch: 1,
                freeze_state: PlacementFreezeState::Active,
                rw_pool: rt_pool.clone(),
                ro_pool: rt_pool.clone(),
            });
        }
        PgFileCustody::new(router, Arc::new(PerOrgTokenBucket::new()))
    };

    // Peer 1 stores blob; brand-new Peer 2 (zero shared memory) reads full + byte range!
    let peer1 = make_custody();
    let peer2 = make_custody();
    let payload = b"AIFINA_SHARED_CUSTODY_BYTES_0123456789ABCDEF";
    let put = peer1
        .put_immutable_blob(
            &ctx_a.org_id,
            payload,
            "application/octet-stream",
            "idem-c1",
        )
        .await
        .map_err(|p| p.detail)?;
    assert!(!put.deduplicated);

    let full = peer2
        .get_blob_stream(&ctx_a.org_id, &put.blob_ref, None, None)
        .await
        .map_err(|p| p.detail)?;
    assert_eq!(full.as_slice(), payload);

    let slice = peer2
        .get_blob_stream(&ctx_a.org_id, &put.blob_ref, Some(7), Some(20))
        .await
        .map_err(|p| p.detail)?;
    assert_eq!(slice.as_slice(), &payload[7..=20]);

    // Cross-org RLS isolation: Org B MUST NOT read Org A's blob!
    let cross_org = peer2
        .get_blob_stream(&ctx_b.org_id, &put.blob_ref, None, None)
        .await;
    assert!(
        cross_org.is_err(),
        "Org B must not access Org A custody blob"
    );

    // Integrity + 402-FZ Legal Hold (423 Locked on delete)
    let verdict = peer2
        .verify_custody_integrity(&ctx_a.org_id, &put.blob_ref)
        .await
        .map_err(|p| p.detail)?;
    assert!(verdict.intact);

    let hold = peer2
        .apply_retention_hold(
            &ctx_a.org_id,
            &put.blob_ref,
            CustodyHoldMode::LegalHold,
            2_000_000_000,
        )
        .await
        .map_err(|p| p.detail)?;
    assert!(hold.locked_http_423);

    let del_err = peer2.delete_blob(&ctx_a.org_id, &put.blob_ref).await;
    match del_err {
        Err(prob) => assert_eq!(prob.code, "aifina.archive.legal_hold_locked"),
        Ok(()) => return Err("delete_blob under LegalHold must fail with 423".to_owned()),
    }

    Ok(())
}
