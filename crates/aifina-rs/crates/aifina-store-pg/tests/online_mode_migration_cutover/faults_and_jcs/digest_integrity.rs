use super::*;

pub(super) async fn detect_tampering(
    ep_src: &MigrationEndpoint,
    ep_dst: &MigrationEndpoint,
    su_dst: &sqlx::PgPool,
    cp_pool: &sqlx::PgPool,
    ten: &TenantId,
    org: &OrgId,
) -> Result<String, String> {
    // 3. B3 regression: corrupt a REAL row in an untouched target DB bucket (NOT the in-memory verifier!),
    // with `dirty_buckets` completely empty -> `execute_4s_cutover` MUST detect target corruption via live
    // target DB readback and abort!
    enable_cdc_capture_drained(ep_src, ten.as_str(), org.as_str(), 1, 2100)
        .await
        .map_err(|e| e.to_string())?;
    let snap = export_consistent_snapshot_with_boundary(ep_src, ten.as_str(), org.as_str(), 1)
        .await
        .map_err(|e| e.to_string())?;
    let tamper_job = PrefixedUlid::generate("job")
        .map_err(|e| e.to_string())?
        .to_string();
    sqlx::query(
        "INSERT INTO aifina_cp.cp_mode_migration_job (id, org_id, migration_kind, source_pod_id, target_pod_id, source_epoch, target_epoch, state)
         VALUES ($1, $2, 'SHARED_TO_DEDICATED', 'pod_s1', 'pod_d2', 1, 2, 'WRITE_FENCED_CUTOVER')",
    ).bind(&tamper_job).bind(org.as_str()).execute(cp_pool).await.map_err(|e| e.to_string())?;
    let mut tv = import_snapshot_scoped(ep_dst, &tamper_job, &snap, 2200)
        .await
        .map_err(|e| e.to_string())?;

    // Tamper directly in `su_dst` on an untouched bucket (1-minor-unit / 1-bit change in total_minor)!
    {
        let mut tx = su_dst.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "UPDATE public.doc_header SET total_minor = total_minor - 1
             WHERE org_id = $1 AND id = 'doc_01J00000000000000000000411'",
        )
        .bind(org.as_str())
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let mut sv = snap.verifiers.clone();
    let tamper_out = execute_4s_cutover(
        cp_pool,
        ep_src,
        ep_dst,
        ten.as_str(),
        org.as_str(),
        &tamper_job,
        1,
        "pod_d2",
        "aifina_p23_flt_dst",
        &mut sv,
        &mut tv,
        &mut BTreeSet::new(),
        2300,
        &FaultInjectionHooks::default(),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        matches!(tamper_out, CutoverOutcome::AbortedSourceReopened { .. }),
        "B3: untouched-bucket target DB corruption MUST block cutover, got {tamper_out:?}"
    );

    Ok(tamper_job)
}
