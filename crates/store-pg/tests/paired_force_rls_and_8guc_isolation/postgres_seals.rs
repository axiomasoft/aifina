use super::*;

#[tokio::test]
async fn worm_roles_42501_vs_owner_55000_and_t12_fin_entry_seal_dual_db_parity()
-> Result<(), String> {
    let pg = isolation_database("journal_seals").await?;
    let su = bootstrap_db(&pg).await?;

    let ten_id = "ten_01J00000000000000000000021";
    let org_id = "org_01J00000000000000000000021";
    let act_id = "usr_01J00000000000000000000021";

    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES ($1, 1000, 'Worm Org', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')",
    )
    .bind(org_id)
    .bind(ten_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    // Seed 1 row in each required WORM table: sys_audit_record, authz_read_audit, tax_calculation
    sqlx::query(
        "INSERT INTO public.sys_audit_record \
         (id, org_id, created_at, actor_kind, actor_id, action, object_type, object_id, correlation_id) \
         VALUES ('aud_01J00000000000000000000021', $1, 1000, 'human', $2, 'test.create', 'doc', 'doc_1', 'cmd_1')",
    )
    .bind(org_id)
    .bind(act_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.authz_read_audit \
         (id, org_id, created_at, version, user_id, actor_kind, resource_type, resource_id, sensitivity, occurred_at, channel, row_count) \
         VALUES ('ara_01J00000000000000000000021', $1, 1000, 1, $2, 'human', 'pii', 'pii_1', 'pii_subject', 1000, 'rest_export', 1)",
    )
    .bind(org_id)
    .bind(act_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.tax_calculation \
         (id, org_id, created_at, calculated_at, engine_version, ruleset_knowledge_at, facts_hash, facts_snapshot, total_tax_minor, status) \
         VALUES ('txc_01J00000000000000000000021', $1, 1000, 1000, '2.0', 1000, 'abc', '{}', 2200, 'POSTED')",
    )
    .bind(org_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let rt_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw"),
        profile: PoolProfile::HttpOltp,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;
    let wrk_pool = DataPlanePoolFactory::connect(&PoolFactoryConfig {
        dsn: pg.dsn(pg.src_db, "aifina_worker", "aifina_wrk_pw"),
        profile: PoolProfile::BackgroundWorker,
        max_connections: 4,
        acquire_timeout_ms: 5_000,
        enable_migrations: false,
    })
    .await
    .map_err(|e| e.to_string())?;

    let ctx = TenantPrologueCtx {
        tenant_id: ten_id.to_owned(),
        org_id: org_id.to_owned(),
        actor_id: act_id.to_owned(),
        active_persona: "builtin.owner".to_owned(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    };

    // 1. Under `aifina_runtime` AND `aifina_worker`: UPDATE / DELETE / TRUNCATE -> SQLSTATE 42501!
    for (role_label, pool) in [("aifina_runtime", &rt_pool), ("aifina_worker", &wrk_pool)] {
        for (tbl, upd_sql, del_sql, trunc_sql) in [
            (
                "sys_audit_record",
                "UPDATE public.sys_audit_record SET action = 'tamper'",
                "DELETE FROM public.sys_audit_record",
                "TRUNCATE TABLE public.sys_audit_record",
            ),
            (
                "authz_read_audit",
                "UPDATE public.authz_read_audit SET channel = 'tamper'",
                "DELETE FROM public.authz_read_audit",
                "TRUNCATE TABLE public.authz_read_audit",
            ),
            (
                "tax_calculation",
                "UPDATE public.tax_calculation SET status = 'TAMPER'",
                "DELETE FROM public.tax_calculation",
                "TRUNCATE TABLE public.tax_calculation",
            ),
        ] {
            for (op, sql) in [
                ("UPDATE", upd_sql),
                ("DELETE", del_sql),
                ("TRUNCATE", trunc_sql),
            ] {
                let mut tx = TenantTx::begin(pool, TenantTxPrologue::write(ctx.clone()))
                    .await
                    .map_err(|e| e.to_string())?;
                let res = sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                    .execute(tx.conn())
                    .await;
                let _ = tx.rollback().await;
                assert!(
                    matches!(res, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
                    "{role_label} {op} on WORM {tbl} must fail with 42501, got {res:?}"
                );
            }
        }
    }

    // 2. Under table owner `aifina_owner` (privileges exist): UPDATE / DELETE / TRUNCATE -> SQLSTATE 55000 (`ERR_WORM_IMMUTABLE`)!
    for (tbl, upd_sql, del_sql, trunc_sql) in [
        (
            "sys_audit_record",
            "UPDATE public.sys_audit_record SET action = 'tamper'",
            "DELETE FROM public.sys_audit_record",
            "TRUNCATE TABLE public.sys_audit_record",
        ),
        (
            "authz_read_audit",
            "UPDATE public.authz_read_audit SET channel = 'tamper'",
            "DELETE FROM public.authz_read_audit",
            "TRUNCATE TABLE public.authz_read_audit",
        ),
        (
            "tax_calculation",
            "UPDATE public.tax_calculation SET status = 'TAMPER'",
            "DELETE FROM public.tax_calculation",
            "TRUNCATE TABLE public.tax_calculation",
        ),
    ] {
        for (op, sql) in [
            ("UPDATE", upd_sql),
            ("DELETE", del_sql),
            ("TRUNCATE", trunc_sql),
        ] {
            let mut tx = su.begin().await.map_err(|e| e.to_string())?;
            sqlx::query("SET LOCAL ROLE aifina_owner")
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
            let res = sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
                .execute(&mut *tx)
                .await;
            let _ = tx.rollback().await;
            assert!(
                matches!(res, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("55000") && d.message().contains("ERR_WORM_IMMUTABLE")),
                "aifina_owner {op} on WORM {tbl} must fail with 55000 ERR_WORM_IMMUTABLE, got {res:?}"
            );
        }
    }

    // 3. T12 `fin_entry_seal` full parity in PG 19 (unsealed, 0-line seal, unbalanced seal, balanced
    //    seal, post-seal line append) + Major 1 (shared global row hijack ban) + Major 4 (T11 ref_jurisdiction)!
    use aifina_testkit::journal_fixture::{
        CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
    };
    let acv_51 = CASH_VERSION;
    let accounts = cash_and_receivable_accounts(org_id, "RUB");
    let fixture = |entry: &str, credit: Option<i64>, borrowed: Option<&str>| {
        let mut f = JournalFixture::new(
            org_id,
            act_id,
            entry,
            "2026-06-15",
            CASH_VERSION,
            RECEIVABLE_VERSION,
        );
        f.credit_amount = credit;
        f.borrowed_seal = borrowed;
        f.sql()
    };
    sqlx::raw_sql(AssertSqlSafe(accounts.clone()))
        .execute(&su)
        .await
        .map_err(|e| format!("PG account seed: {e}"))?;

    // 3a. PG 19 unsealed `fin_journal_entry` fails on COMMIT (deferred FK 23503)
    let entry_unsealed = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_unsealed = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let rows = fixture(&entry_unsealed, None, None)?.headers;
    sqlx::raw_sql(AssertSqlSafe(rows))
        .execute(tx_unsealed.conn())
        .await
        .map_err(|e| e.to_string())?;
    let commit_err = tx_unsealed.commit().await;
    assert!(
        commit_err.is_err(),
        "PG 19 unsealed fin_journal_entry MUST fail at COMMIT via DEFERRABLE FK to fin_entry_seal"
    );

    // 3b. PG 19 zero-line seal MUST fail with 23514 ERR_LEDGER_MIN_LINES (Blocker 1)
    let entry_empty = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_empty = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let rows = fixture(&entry_empty, None, None)?.headers;
    sqlx::raw_sql(AssertSqlSafe(rows))
        .execute(tx_empty.conn())
        .await
        .map_err(|e| e.to_string())?;
    let zero_seal = sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES ($1, $2, 1000, $3)",
    )
    .bind(org_id)
    .bind(&entry_empty)
    .bind(act_id)
    .execute(tx_empty.conn())
    .await;
    let _ = tx_empty.rollback().await;
    assert!(
        matches!(zero_seal, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23514") && d.message().contains("ERR_LEDGER_MIN_LINES")),
        "PG 19 sealing 0-line entry must fail with 23514 ERR_LEDGER_MIN_LINES, got {zero_seal:?}"
    );

    // 3c. PG 19 unbalanced 2-line seal MUST fail with 23514 ERR_I1A_BALANCE_MISMATCH
    let entry_unbal = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_unbal = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let unbalanced = fixture(&entry_unbal, Some(9_000), None)?;
    let rows = unbalanced.headers + &unbalanced.lines + &unbalanced.pairs;
    sqlx::raw_sql(AssertSqlSafe(rows))
        .execute(tx_unbal.conn())
        .await
        .map_err(|e| e.to_string())?;
    let unbal_seal = sqlx::query(
        "INSERT INTO public.fin_entry_seal (org_id, entry_id, sealed_at, sealed_by) VALUES ($1, $2, 1000, $3)",
    )
    .bind(org_id)
    .bind(&entry_unbal)
    .bind(act_id)
    .execute(tx_unbal.conn())
    .await;
    let _ = tx_unbal.rollback().await;
    assert!(
        matches!(unbal_seal, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23514") && d.message().contains("ERR_I1A_BALANCE_MISMATCH")),
        "PG 19 sealing unbalanced entry must fail with 23514 ERR_I1A_BALANCE_MISMATCH, got {unbal_seal:?}"
    );

    // 3d. PG 19 balanced 2-line entry seals & commits cleanly; appending a line after seal FAILS!
    let entry_pg_ok = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_ok = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let rows = fixture(&entry_pg_ok, None, None)?.complete();
    sqlx::raw_sql(AssertSqlSafe(rows))
        .execute(tx_ok.conn())
        .await
        .map_err(|e| e.to_string())?;
    tx_ok.commit().await.map_err(|e| e.to_string())?;

    let mut tx_post_seal = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let post_seal_ins = sqlx::query(
        "INSERT INTO public.fin_journal_line \
         (id, org_id, created_at, entry_id, book_code, line_no, side, account_version_id, amount_minor, currency, base_amount_minor, qty_micro, is_red_storno, is_sensitive_entry,recon_bridge_code) \
         VALUES ('jln_01J00000000000000000000205', $1, 1000, $2, 'MGMT', 3, 'debit', $3, 100, 'RUB', 100, 0, FALSE, FALSE,'SCOPE_MGMT_ONLY')",
    )
    .bind(org_id)
    .bind(&entry_pg_ok)
    .bind(acv_51)
    .execute(tx_post_seal.conn())
    .await;
    let _ = tx_post_seal.rollback().await;
    assert!(
        matches!(post_seal_ins, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("55000") && d.message().contains("ERR_ENTRY_ALREADY_SEALED")),
        "PG 19 appending line after seal must fail with ERR_ENTRY_ALREADY_SEALED, got {post_seal_ins:?}"
    );

    // 3d-R3. Regression (B1): PG 19 MUST reject a zero-line header borrowing another entry's valid seal!
    let entry_pg_borrow = PrefixedUlid::generate("jrn")
        .map_err(|e| e.to_string())?
        .to_string();
    let mut tx_borrow = TenantTx::begin(&rt_pool, TenantTxPrologue::write(ctx.clone()))
        .await
        .map_err(|e| e.to_string())?;
    let borrowed = fixture(&entry_pg_borrow, None, Some(&entry_pg_ok))?;
    let borrow_ins = sqlx::raw_sql(AssertSqlSafe(borrowed.headers))
        .execute(tx_borrow.conn())
        .await;
    let _ = tx_borrow.rollback().await;
    assert!(
        matches!(borrow_ins, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23514") && d.constraint() == Some("chk_fin_journal_entry_seal_self")),
        "PG 19 fin_journal_entry referencing another entry's seal MUST fail with 23514 CHECK violation, got {borrow_ins:?}"
    );

    // 3e. Regression (Major 1): `axioma_ledger_guard` CANNOT take ownership of global `authz_role` (org_id IS NULL)
    sqlx::query(
        "INSERT INTO public.authz_role (id, org_id, created_at, version, key, kind, title, status) \
         VALUES ('rol_01J00000000000000000000091', NULL, 1000, 1, 'builtin.global_test', 'builtin', 'Global', 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let mut tx_guard = su.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("SET LOCAL ROLE axioma_ledger_guard")
        .execute(&mut *tx_guard)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query("SELECT set_config('axioma.org_id', $1, true)")
        .bind(org_id)
        .execute(&mut *tx_guard)
        .await
        .map_err(|e| e.to_string())?;
    let guard_hijack = sqlx::query(
        "UPDATE public.authz_role SET org_id = $1 WHERE id = 'rol_01J00000000000000000000091'",
    )
    .bind(org_id)
    .execute(&mut *tx_guard)
    .await;
    let _ = tx_guard.rollback().await;
    assert!(
        matches!(guard_hijack, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("42501")),
        "axioma_ledger_guard must be rejected (42501) when attempting to take ownership of global authz_role, got {guard_hijack:?}"
    );

    // 3f. Regression (Major 4): PG 19 T11 `ref_jurisdiction` rejects overlapping active versions (23P01)
    sqlx::query(
        "INSERT INTO public.ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000001', 1000, '2026-01-01', '2026-07-01', 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ\"}')",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let jur_overlap = sqlx::query(
        "INSERT INTO public.ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000002', 1000, '2026-06-01', NULL, 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ v2\"}')",
    )
    .execute(&su)
    .await;
    assert!(
        matches!(jur_overlap, Err(sqlx::Error::Database(ref d)) if d.code().as_deref() == Some("23P01")),
        "PG 19 overlapping active ref_jurisdiction versions must fail with 23P01, got {jur_overlap:?}"
    );
    // Adjacent non-overlapping [2026-07-01, NULL) succeeds cleanly!
    sqlx::query(
        "INSERT INTO public.ref_jurisdiction \
         (id, created_at, valid_from, valid_to, recorded_at, kind, code, path, name_i18n) \
         VALUES ('jur_01J00000000000000000000003', 1000, '2026-07-01', NULL, 1000, 'country', 'RU', '/RU', '{\"ru\":\"РФ v2\"}')",
    )
    .execute(&su)
    .await
    .map_err(|e| format!("non-overlapping ref_jurisdiction should succeed: {e}"))?;

    super::sqlite_seals::verify_sqlite_seals(org_id, act_id, &accounts, &entry_unsealed, fixture)?;
    rt_pool.close().await;
    wrk_pool.close().await;
    su.close().await;
    Ok(())
}
