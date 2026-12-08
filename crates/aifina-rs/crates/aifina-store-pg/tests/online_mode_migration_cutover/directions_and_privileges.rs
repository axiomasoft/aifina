//! Verifies all 5 online migration directions (`SHARED_TO_DEDICATED`, `DEDICATED_TO_SHARED`,
//! `CLOUD_TO_ONPREM`, `ONPREM_TO_CLOUD`, `STANDALONE_TO_CLOUD`), `aifina_migrator` `FORCE RLS`
//! cross-org denial, and P2.3 `sys_*` paired RLS isolation.

use aifina_store_pg::{
    CutoverOutcome, DataPlanePoolFactory, FaultInjectionHooks, MigrationDirection,
    MigrationEndpoint, OnlineModeMigrationOrchestrator, PgStoreError, PoolFactoryConfig,
    PoolProfile, TenantPrologueCtx, TenantTx, TenantTxPrologue, enable_cdc_capture_drained,
    export_consistent_snapshot_with_boundary, import_snapshot_scoped,
};
use aifina_store_sqlite::standalone_db_opener::{
    DeviceProfile, SyncProfile, open_hardened_connection,
};
use zeroize::Zeroizing;

use super::fixtures::{
    TempDirGuard, TestPg19, bootstrap_pg_src_and_dst, bootstrap_sqlite_p23,
    bootstrap_sqlite_p23_encrypted, connect_raw, register_cp_org_placement, seed_pg_10k_or_n_rows,
    seed_pg_org_and_accounts,
};

#[tokio::test]
async fn all_five_directions_migrator_rls_and_p23_sys_tables_isolated() -> Result<(), String> {
    let pg = TestPg19::start("dir5", "aifina_p23_src", "aifina_p23_su_pw")?;
    let (su_src, su_dst) = bootstrap_pg_src_and_dst(&pg, "aifina_p23_dst").await?;
    let tmp = TempDirGuard::new("dir5")?;

    let cp_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(&pg.src_db, "aifina_cp_runtime", "aifina_cp_pw"),
        profile: PoolProfile::ControlPlaneRuntime,
        max_connections: 8,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let mig_src = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(&pg.src_db, "aifina_migrator", "aifina_mig_pw"),
        profile: PoolProfile::DirectMigrator,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let mig_dst = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn("aifina_p23_dst", "aifina_migrator", "aifina_mig_pw"),
        profile: PoolProfile::DirectMigrator,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let rt_src = connect_raw(&pg.dsn(&pg.src_db, "aifina_runtime", "aifina_rt_pw"), 4).await?;

    let ten = "ten_01J00000000000000000000101";
    let org_alpha = "org_01J00000000000000000000101";
    let org_beta = "org_01J00000000000000000000102";
    let act_alpha = "usr_01J00000000000000000000101";

    seed_pg_org_and_accounts(&su_src, ten, org_alpha, 1, "ACTIVE", false).await?;
    seed_pg_org_and_accounts(&su_src, ten, org_beta, 1, "ACTIVE", false).await?;
    seed_pg_org_and_accounts(&su_dst, ten, org_alpha, 1, "DRAINING_FREEZE", true).await?;
    seed_pg_org_and_accounts(&su_dst, ten, org_beta, 1, "DRAINING_FREEZE", true).await?;
    seed_pg_10k_or_n_rows(&su_src, org_alpha, act_alpha, 20).await?;

    // B1 regression seed: populate non-6-table tenant data (`party_party`, `doc_line`, `sys_outbox`)
    // on source so all 5 migration hops prove 100% full-schema parity (zero silently omitted tables).
    {
        let mut tx = su_src.begin().await.map_err(|e| e.to_string())?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "UPDATE public.core_organization
             SET settings = '{\"currencyPrecision\":2,\"hopParity\":true}', period_locked_until = 202605
             WHERE id = $1",
        )
        .bind(org_alpha)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.party_party
             (id, org_id, created_at, kind, name, name_sort_key, ext, is_active, is_folder, hierarchy_path)
             VALUES ('pty_01J00000000000000000000101', $1, 1000, 'COUNTERPARTY', 'Acme Global', 'acme global', '{}', TRUE, FALSE, '/')",
        )
        .bind(org_alpha)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_header
             (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000111', $1, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 25000, 0, 'API', '{}')",
        )
        .bind(org_alpha)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.doc_line
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
             VALUES ('dln_01J00000000000000000000111', $1, 1000, 'doc_01J00000000000000000000111', 1, 100000000000, 25000, 25000, 0, '{}')",
        )
        .bind(org_alpha)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO public.sys_outbox
             (event_id, org_id, topic, payload_jcs, status, occurred_at_ms, created_at_ms)
             VALUES ('evt_01J00000000000000000000101', $1, 'party.created', '{\"party\":\"pty_01J00000000000000000000101\"}', 'PENDING', 1000, 1000)",
        )
        .bind(org_alpha)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
    }

    // 1. Cross-org denial with ACTUAL `aifina_migrator` role + `SET LOCAL session_replication_role = replica`
    let mut tx_mig = TenantTx::begin(
        &mig_dst,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten.to_owned(),
            org_id: org_alpha.to_owned(),
            actor_id: "sys:migrator".to_owned(),
            active_persona: "sys.migrator".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
            sandbox: false,
            placement_epoch: 1,
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(tx_mig.conn())
        .await
        .map_err(|e| e.to_string())?;
    let cross_org_err = sqlx::query(
        "INSERT INTO public.doc_header
         (id, org_id, created_at, doc_type, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
         VALUES ('doc_01J00000000000000000000999', $1, 1000, 'INVOICE', 20260601, '2026-06-01', 'DRAFT', 'USD', 100, 0, 'API', '{}')",
    )
    .bind(org_beta)
    .execute(tx_mig.conn())
    .await;
    assert!(
        cross_org_err.is_err(),
        "aifina_migrator cross-org INSERT MUST fail under FORCE RLS"
    );
    let _ = tx_mig.rollback().await;

    // 2. Sandbox + missing-GUC write admission & P2.3 `sys_*` paired FORCE RLS denial
    let no_guc_res = sqlx::query(
        "INSERT INTO public.sys_tenant_sync_seq (org_id, last_commit_seq) VALUES ($1, 1)",
    )
    .bind(org_alpha)
    .execute(&rt_src)
    .await;
    assert!(
        no_guc_res.is_err(),
        "missing GUC write on sys_tenant_sync_seq MUST fail closed"
    );

    let mut sb_tx = TenantTx::begin(
        &rt_src,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten.to_owned(),
            org_id: org_alpha.to_owned(),
            actor_id: act_alpha.to_owned(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            sandbox: true,
            placement_epoch: 1,
        }),
    )
    .await
    .map_err(|e| e.to_string())?;
    let sb_err = sqlx::query(
        "INSERT INTO public.doc_header
         (id, org_id, created_at, doc_type, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
         VALUES ('doc_01J00000000000000000000998', $1, 1000, 'INVOICE', 20260601, '2026-06-01', 'DRAFT', 'USD', 100, 0, 'API', '{}')",
    )
    .bind(org_alpha)
    .execute(sb_tx.conn())
    .await;
    assert!(
        sb_err.is_err(),
        "sandbox session MUST be rejected by write admission trigger"
    );
    let _ = sb_tx.rollback().await;

    // 3. Execute ALL 5 directions sequentially across org_alpha (`epoch 1 -> 2 -> 3 -> 4 -> 5 -> 6`)!
    register_cp_org_placement(
        &cp_pool,
        ten,
        org_alpha,
        "pod_s1",
        &pg.src_db,
        "pod_d2",
        "aifina_p23_dst",
        1,
    )
    .await?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
         VALUES ('pod_onp', 'DEDICATED_DB', '127.0.0.1:0', '127.0.0.1:0', 'sqlite_onp', 1, 'ONLINE_ACCEPTING'),
                ('pod_sa', 'DEDICATED_DB', '127.0.0.1:0', '127.0.0.1:0', 'sqlite_sa', 1, 'ONLINE_ACCEPTING')
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(&cp_pool)
    .await
    .map_err(|e| e.to_string())?;

    let ep_pg_src = MigrationEndpoint::Pg {
        migrator_pool: mig_src.clone(),
    };
    let ep_pg_dst = MigrationEndpoint::Pg {
        migrator_pool: mig_dst.clone(),
    };
    let onprem_sqlite = tmp.path.join("onprem.sqlite");
    let sa_sqlite = tmp.path.join("standalone.sqlite");
    bootstrap_sqlite_p23(&onprem_sqlite, ten, org_alpha, 3, "DRAINING_FREEZE", true)?;
    bootstrap_sqlite_p23(&sa_sqlite, ten, org_alpha, 5, "ACTIVE", false)?;
    let ep_onprem = MigrationEndpoint::sqlite_plaintext(onprem_sqlite.clone());
    let _ep_sa = MigrationEndpoint::sqlite_plaintext(sa_sqlite.clone());

    let hops = [
        (
            MigrationDirection::SharedToDedicated,
            &ep_pg_src,
            &ep_pg_dst,
            "pod_s1",
            "pod_d2",
            "aifina_p23_dst",
            1i64,
        ),
        (
            MigrationDirection::DedicatedToShared,
            &ep_pg_dst,
            &ep_pg_src,
            "pod_d2",
            "pod_s1",
            pg.src_db.as_str(),
            2i64,
        ),
        (
            MigrationDirection::CloudToOnprem,
            &ep_pg_src,
            &ep_onprem,
            "pod_s1",
            "pod_onp",
            "onprem.sqlite",
            3i64,
        ),
        (
            MigrationDirection::OnpremToCloud,
            &ep_onprem,
            &ep_pg_dst,
            "pod_onp",
            "pod_d2",
            "aifina_p23_dst",
            4i64,
        ),
    ];

    for (dir, src, dst, spod, dpod, ddb, epoch) in hops {
        let orch = OnlineModeMigrationOrchestrator::new(&cp_pool, src, dst);
        let rep = orch
            .run(
                ten,
                org_alpha,
                dir,
                spod,
                dpod,
                ddb,
                epoch,
                2000 + epoch * 100,
                None,
                &FaultInjectionHooks::default(),
            )
            .await
            .map_err(|e| format!("{dir:?} failed: {e}"))?;
        assert!(
            matches!(rep.outcome, CutoverOutcome::Committed { new_epoch, fence_duration_ms, .. } if new_epoch == epoch + 1 && fence_duration_ms <= 4_000),
            "hop {dir:?} at epoch {epoch} did not commit cleanly: {:?}",
            rep.outcome
        );
        if dir == MigrationDirection::CloudToOnprem {
            let mut snap =
                export_consistent_snapshot_with_boundary(&ep_onprem, ten, org_alpha, epoch + 1)
                    .await
                    .map_err(|e| e.to_string())?;
            let rollup = snap
                .tables
                .get_mut("rpt_rollup_account_day")
                .and_then(|rows| rows.first_mut())
                .ok_or("missing posted account rollup")?;
            rollup["snapshot_xmin"] = serde_json::json!("0");
            let err = import_snapshot_scoped(&ep_onprem, "divergent_rollup", &snap, 2500)
                .await
                .err()
                .ok_or("conflicting immutable rollup did not abort the import")?;
            assert!(
                matches!(err, PgStoreError::CutoverAborted(ref reason)
                if reason.contains("rpt_rollup_account_day")),
                "{err}"
            );
            let check = rusqlite::Connection::open(&onprem_sqlite).map_err(|e| e.to_string())?;
            let (fenced, installed): (bool, bool) = check
                .query_row(
                    "SELECT write_fenced, EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger'
                   AND name='journal_publish_rollups') FROM sys_org_local_epoch WHERE org_id=?1",
                    [org_alpha],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(|e| e.to_string())?;
            assert!(
                !fenced && installed,
                "rollback must preserve active placement and its projection"
            );
        }
    }

    // Verify B1 full-table parity survived ALL 4 PG <-> SQLite hops onto `su_dst` (`party_party`, `doc_line`, `sys_outbox`)
    let dst_parties: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.party_party WHERE org_id = $1")
            .bind(org_alpha)
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    let dst_lines: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.doc_line WHERE org_id = $1")
            .bind(org_alpha)
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    let dst_outbox: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.sys_outbox WHERE org_id = $1")
            .bind(org_alpha)
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        dst_parties, 1,
        "party_party must survive all migration hops"
    );
    assert_eq!(dst_lines, 1, "doc_line must survive all migration hops");
    assert_eq!(dst_outbox, 1, "sys_outbox must survive all migration hops");
    let (dst_org_settings, dst_org_lock): (String, Option<i64>) = sqlx::query_as(
        "SELECT settings, period_locked_until FROM public.core_organization WHERE id = $1",
    )
    .bind(org_alpha)
    .fetch_one(&su_dst)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        dst_org_settings, "{\"currencyPrecision\":2,\"hopParity\":true}",
        "B1: core_organization.settings MUST survive all PG <-> SQLite migration hops"
    );
    assert_eq!(
        dst_org_lock,
        Some(202605),
        "B1: core_organization.period_locked_until MUST survive all PG <-> SQLite migration hops"
    );

    // B2 regression: SQLite fenced write-admission MUST block INSERT, UPDATE, and DELETE on `doc_line`
    // and `party_party`, AND CDC capture MUST record INSERT/UPDATE/DELETE on `doc_line` & `party_party`.
    {
        let b2_sqlite = tmp.path.join("b2_triggers.sqlite");
        bootstrap_sqlite_p23(&b2_sqlite, ten, org_alpha, 1, "ACTIVE", false)?;
        let conn = rusqlite::Connection::open(&b2_sqlite).map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE sys_org_local_epoch SET cdc_capture_on = 1 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO doc_header
             (id, org_id, created_at, doc_type, draft_revision, doc_date, economic_date, status, currency, total_minor, total_tax_minor, origin, ext)
             VALUES ('doc_01J00000000000000000000511', ?1, 1000, 'INVOICE', 0, 20260601, '2026-06-01', 'DRAFT', 'USD', 1000, 0, 'API', '{}')",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO doc_line
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
             VALUES ('dln_01J00000000000000000000511', ?1, 1000, 'doc_01J00000000000000000000511', 1, 100000000000, 1000, 1000, 0, '{}')",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE doc_line SET amount_minor = 2000 WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000511'",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "DELETE FROM doc_line WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000511'",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        let cdc_dln_ops: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sys_migration_cdc_log WHERE org_id = ?1 AND table_name = 'doc_line'",
                rusqlite::params![org_alpha],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())?;
        assert_eq!(
            cdc_dln_ops, 3,
            "SQLite doc_line INSERT+UPDATE+DELETE MUST emit 3 CDC log rows"
        );
        // Re-insert doc_line while unfenced, then FENCE and verify INSERT, UPDATE, and DELETE ALL fail!
        conn.execute(
            "INSERT INTO doc_line
             (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
             VALUES ('dln_01J00000000000000000000512', ?1, 1000, 'doc_01J00000000000000000000511', 2, 100000000000, 1000, 1000, 0, '{}')",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        assert!(
            conn.execute(
                "INSERT INTO doc_line
                 (id, org_id, created_at, document_id, line_no, qty_scaled11, price_minor, amount_minor, tax_amount_minor, ext)
                 VALUES ('dln_01J00000000000000000000513', ?1, 1000, 'doc_01J00000000000000000000511', 3, 100000000000, 1000, 1000, 0, '{}')",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "fenced SQLite MUST reject doc_line INSERT"
        );
        assert!(
            conn.execute(
                "UPDATE doc_line SET amount_minor = 9999 WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000512'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "fenced SQLite MUST reject doc_line UPDATE"
        );
        assert!(
            conn.execute(
                "DELETE FROM doc_line WHERE org_id = ?1 AND id = 'dln_01J00000000000000000000512'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "fenced SQLite MUST reject doc_line DELETE"
        );
        // B2 Round-3 regression: fenced SQLite MUST reject DELETE and non-reconciliation UPDATE on
        // `sys_external_effect_intent` (both when `write_fenced=1` AND when `effect_admission_open=0`),
        // and reject portable `core_organization` mutations while fenced!
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 0, effect_admission_open = 1 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        conn.execute(
            "INSERT INTO sys_external_effect_intent
             (org_id, cmd_id, idempotency_key, effect_seq, placement_epoch, writer_epoch, gateway_kind, payload_jcs, state, updated_at_ms)
             VALUES (?1, 'cmd_01J00000000000000000000591', 'idem_b2_sent_591', 1, 1, 1, 'BANK', '{\"amt\":\"100\"}', 'SENT', 1000),
                    (?1, 'cmd_01J00000000000000000000592', 'idem_b2_disp_592', 2, 1, 1, 'BANK', '{\"amt\":\"200\"}', 'DISPATCHING', 1000)",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;

        // Fence both write_fenced=1 and effect_admission_open=0 -> DELETE SENT intent MUST fail!
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 0 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        assert!(
            conn.execute(
                "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: fenced SQLite (write_fenced=1, effect_admission_open=0) MUST reject SENT intent DELETE"
        );
        assert!(
            conn.execute(
                "UPDATE sys_external_effect_intent SET payload_jcs = '{\"tampered\":true}' WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: fenced SQLite MUST reject tampering UPDATE on SENT intent"
        );
        assert!(
            conn.execute(
                "UPDATE core_organization SET settings = '{\"tampered\":true}' WHERE id = ?1",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B1: fenced SQLite MUST reject core_organization.settings UPDATE"
        );

        // With write_fenced=0, effect_admission_open=0 -> DELETE MUST still fail, while reconciling DISPATCHING succeeds!
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 0, effect_admission_open = 0 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        assert!(
            conn.execute(
                "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: SQLite with effect_admission_open=0 MUST reject intent DELETE"
        );
        conn.execute(
            "UPDATE sys_external_effect_intent SET state = 'SENT_EXTERNAL_RECONCILED' WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000592'",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| format!("reconciling DISPATCHING intent before write fence must remain allowed: {e}"))?;

        // With write_fenced=1, effect_admission_open=1 -> DELETE MUST fail!
        conn.execute(
            "UPDATE sys_org_local_epoch SET write_fenced = 1, effect_admission_open = 1 WHERE org_id = ?1",
            rusqlite::params![org_alpha],
        )
        .map_err(|e| e.to_string())?;
        assert!(
            conn.execute(
                "DELETE FROM sys_external_effect_intent WHERE org_id = ?1 AND cmd_id = 'cmd_01J00000000000000000000591'",
                rusqlite::params![org_alpha],
            )
            .is_err(),
            "B2: SQLite with write_fenced=1 MUST reject intent DELETE"
        );
    }

    // 5th direction + M3 regression: STANDALONE_TO_CLOUD from a REAL encrypted `sqlite3mc 2.7.1` DB with 256-bit DEK!
    let org_sa = "org_01J00000000000000000000103";
    seed_pg_org_and_accounts(&su_dst, ten, org_sa, 1, "DRAINING_FREEZE", true).await?;
    register_cp_org_placement(
        &cp_pool,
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
    let sa_orch = OnlineModeMigrationOrchestrator::new(&cp_pool, &ep_sa2, &ep_pg_dst);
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
            .fetch_one(&su_dst)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(sa_party_dst, 1);

    // Verify source `ep_pg_src` for org_alpha is now MOVED_READ_ONLY (4 -> Onprem moved out) & rejects writes
    let src_err = TenantTx::begin(
        &rt_src,
        TenantTxPrologue::write(TenantPrologueCtx {
            tenant_id: ten.to_owned(),
            org_id: org_alpha.to_owned(),
            actor_id: act_alpha.to_owned(),
            active_persona: "builtin.owner".to_owned(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            sandbox: false,
            placement_epoch: 5,
        }),
    )
    .await;
    if let Ok(mut tx) = src_err {
        assert!(matches!(
            tx.assert_write_admission().await,
            Err(PgStoreError::PlacementFenced(_))
        ));
        let _ = tx.rollback().await;
    }
    Ok(())
}
