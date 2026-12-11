use super::*;

pub(super) async fn verify_encrypted_source(
    tmp: &TempDirGuard,
    ten: &str,
    su_dst: &sqlx::PgPool,
    cp_pool: &sqlx::PgPool,
    ep_pg_dst: &MigrationEndpoint,
) -> Result<(), String> {
    // 5th direction + M3 regression: STANDALONE_TO_CLOUD from a REAL encrypted `sqlite3mc 2.7.1` DB with 256-bit DEK!
    let org_sa = "org_01J00000000000000000000103";
    seed_pg_org_and_accounts(su_dst, ten, org_sa, 1, "DRAINING_FREEZE", true).await?;
    register_cp_org_placement(
        cp_pool,
        ten,
        org_sa,
        "pod_sa",
        "sa.sqlite",
        "pod_d2",
        "aifina_p23_dst",
        1,
    )
    .await?;
    let sa2_sqlite = tmp.path.join("sa2_encrypted.sqlite");
    let sa2_dek = Zeroizing::new([0x42u8; 32]);
    bootstrap_sqlite_p23_encrypted(&sa2_sqlite, &sa2_dek, ten, org_sa, 1, "ACTIVE", false)?;
    {
        let (conn, _guard) = open_hardened_connection(
            &sa2_sqlite,
            &sa2_dek,
            false,
            SyncProfile::StrictPowerLoss,
            DeviceProfile::Desktop,
        )
        .map_err(|e| format!("reopen encrypted sa2: {e}"))?;
        conn.execute(
            "INSERT INTO doc_header
             (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000555', ?1, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 77700, 0, 'API', '{}')",
            rusqlite::params![org_sa],
        ).map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO party_party
             (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path)
             VALUES ('pty_01J00000000000000000000555', ?1, 1000, 'COUNTERPARTY', 'Encrypted SA Party', 'encrypted sa party', '{}', 1, 0, '/')",
            rusqlite::params![org_sa],
        ).map_err(|e| e.to_string())?;
    }
    // Opening encrypted SQLite WITHOUT DEK MUST fail closed (M3 negative check)!
    let ep_sa2_no_key = MigrationEndpoint::sqlite_plaintext(sa2_sqlite.clone());
    assert!(
        enable_cdc_capture_drained(&ep_sa2_no_key, ten, org_sa, 1, 8900)
            .await
            .is_err(),
        "opening encrypted sqlite3mc without DEK MUST fail closed"
    );

    let ep_sa2 = MigrationEndpoint::sqlite_encrypted(sa2_sqlite, Zeroizing::new(*sa2_dek));
    let sa_orch = OnlineModeMigrationOrchestrator::new(cp_pool, &ep_sa2, ep_pg_dst);
    let rep_sa = sa_orch
        .run(
            ten,
            org_sa,
            MigrationDirection::StandaloneToCloud,
            "pod_sa",
            "pod_d2",
            "aifina_p23_dst",
            1,
            9000,
            None,
            &FaultInjectionHooks::default(),
        )
        .await
        .map_err(|e| format!("StandaloneToCloud encrypted failed: {e}"))?;
    assert!(matches!(
        rep_sa.outcome,
        CutoverOutcome::Committed { new_epoch: 2, .. }
    ));
    let sa_party_dst: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.party_party WHERE org_id = $1")
            .bind(org_sa)
            .fetch_one(su_dst)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(sa_party_dst, 1);
    Ok(())
}
