use super::*;

pub(super) async fn verify_snapshot_replay(
    ep_src: &MigrationEndpoint,
    ep_dst: &MigrationEndpoint,
    su_src: &sqlx::PgPool,
    su_dst: &sqlx::PgPool,
    ten: &str,
    org: &str,
) -> Result<(), String> {
    // 1. Drained CDC enable + snapshot boundary with an overlapping PG write TX
    enable_cdc_capture_drained(ep_src, ten, org, 1, 1000)
        .await
        .map_err(|e| e.to_string())?;
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_header
             (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01A00000000000000000000700', $1, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 55500, 0, 'API', '{}'),
                    ('doc_01J00000000000000000000701', $1, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 11100, 0, 'API', '{}')",
        ).bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    let snap = export_consistent_snapshot_with_boundary(ep_src, ten, org, 1)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        !snap.covered_cdc_seqs.is_empty(),
        "snapshot boundary MUST capture pre-snapshot cdc_seq"
    );
    let job_id = "job_01J00000000000000000000201";
    let mut dst_v = import_snapshot_scoped(ep_dst, job_id, &snap, 2000)
        .await
        .map_err(|e| e.to_string())?;
    ack_covered_boundary_on_source(ep_src, ten, org, 1, &snap.covered_cdc_seqs, 2000)
        .await
        .map_err(|e| e.to_string())?;

    // 2. Inject repeated UPDATES + DELETE + non-6-table (`party_party`, `sys_outbox`) CDC writes after snapshot!
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SELECT set_config('axioma.org_id', $1, true), set_config('axioma.placement_epoch', '1', true)")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.doc_header SET total_minor = 22200 WHERE org_id = $1 AND id = 'doc_01J00000000000000000000701'")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("UPDATE public.doc_header SET total_minor = 33300 WHERE org_id = $1 AND id = 'doc_01J00000000000000000000701'")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM public.doc_header WHERE org_id = $1 AND id = 'doc_01J00000000000000000000701'")
            .bind(org).execute(&mut *tx).await.map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.party_party
             (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path)
             VALUES ('pty_01J00000000000000000000701', $1, 1000, 'COUNTERPARTY', 'CDC Party', 'cdc party', '{}', TRUE, FALSE, '/')",
        )
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        // B1 regression: mutate `core_organization.settings` AND `period_locked_until` during catch-up!
        sqlx::query(
            "UPDATE public.core_organization
             SET settings = '{\"fiscalMode\":\"USN_6\",\"lockStrict\":true}', period_locked_until = 202606
             WHERE id = $1",
        )
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.sys_outbox
             (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms)
             VALUES ('evt_01J00000000000000000000701', $1, 'cdc.party', '{\"id\":\"pty_01J00000000000000000000701\"}', 'PENDING', 1000, 1000)",
        )
        .bind(org)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // Kill between target CDC commit and source ack -> target committed + receipt + durable digest state committed,
    // source applied_at IS NULL!
    let mut src_v = snap.verifiers.clone();
    let mut dirty = BTreeSet::new();
    let crash_res = poll_and_apply_cdc_batch(
        ep_src, ep_dst, ten, org, job_id, 1, 500, &mut src_v, &mut dst_v, &mut dirty, 3000, true,
    )
    .await;
    assert!(matches!(crash_res, Err(PgStoreError::CutoverAborted(_))));

    // M4 regression: simulate real process restart by DROPPING the old in-memory `dst_v` & `dirty` maps
    // completely and starting from fresh empty maps. `poll_and_apply_cdc_batch` MUST reload the crash-atomic
    // `sys_migration_digest_state` from target DB without losing the committed digest delta!
    drop(dst_v);
    drop(dirty);
    let mut fresh_dst_v = BTreeMap::new();
    let mut fresh_dirty = BTreeSet::new();
    let replayed = poll_and_apply_cdc_batch(
        ep_src,
        ep_dst,
        ten,
        org,
        job_id,
        1,
        500,
        &mut src_v,
        &mut fresh_dst_v,
        &mut fresh_dirty,
        3100,
        false,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(replayed >= 1);
    assert_eq!(
        src_v["doc_header"].xor_digest, fresh_dst_v["doc_header"].xor_digest,
        "fresh restarted coordinator MUST recover exact crash-atomic XOR digest from sys_migration_digest_state"
    );
    assert_eq!(
        src_v["doc_header"].row_count,
        fresh_dst_v["doc_header"].row_count
    );
    assert_eq!(
        src_v["party_party"].xor_digest,
        fresh_dst_v["party_party"].xor_digest
    );
    assert_eq!(
        src_v["sys_outbox"].xor_digest,
        fresh_dst_v["sys_outbox"].xor_digest
    );
    assert_eq!(
        src_v["core_organization"].xor_digest, fresh_dst_v["core_organization"].xor_digest,
        "B1: core_organization catch-up digest MUST match after restart"
    );
    assert!(
        fresh_dst_v["doc_header"]
            .bucket_digests
            .contains_key("01A000"),
        "M4: untouched populated bucket 01A000 MUST survive restart reload into empty verifier"
    );
    let (dst_org_settings, dst_org_lock, dst_org_fence): (String, Option<i64>, String) =
        sqlx::query_as(
            "SELECT settings, period_locked_until, write_fence_state FROM public.core_organization WHERE id = $1",
        )
        .bind(org)
        .fetch_one(su_dst)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(
        dst_org_settings, "{\"fiscalMode\":\"USN_6\",\"lockStrict\":true}",
        "B1: core_organization.settings change during catch-up MUST reach target"
    );
    assert_eq!(
        dst_org_lock,
        Some(202606),
        "B1: core_organization.period_locked_until change during catch-up MUST reach target"
    );
    assert_eq!(
        dst_org_fence, "DRAINING_FREEZE",
        "B1: target core_organization.write_fence_state MUST remain fenced before cutover"
    );
    let pty_dst_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.party_party WHERE org_id = $1")
            .bind(org)
            .fetch_one(su_dst)
            .await
            .map_err(|e| e.to_string())?;
    let outbox_dst_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(org)
            .fetch_one(su_dst)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(pty_dst_cnt, 1, "B1: party_party CDC must reach target");
    assert_eq!(outbox_dst_cnt, 1, "B1: sys_outbox CDC must reach target");
    Ok(())
}
