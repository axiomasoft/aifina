use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roles_are_nobypassrls_and_nosuperuser() -> Result<(), String> {
    let pg = shared_pg19()?;
    let su = bootstrap_pg19(pg).await?;

    // 1. Check all 9 named roles in pg_roles
    let expected_roles = [
        ("aifina_owner", false, false),
        ("aifina_cp_owner", false, false),
        ("axioma_app", false, false),
        ("axioma_ledger_guard", false, false),
        ("aifina_migrator", true, false),
        ("aifina_runtime", true, false),
        ("aifina_worker", true, false),
        ("aifina_cp_runtime", true, false),
        ("aifina_replicator", true, true),
    ];

    for (role, expect_login, expect_repl) in expected_roles {
        let row = sqlx::query(
            "SELECT rolsuper, rolbypassrls, rolcreatedb, rolcreaterole, rolcanlogin, rolreplication
             FROM pg_roles WHERE rolname = $1",
        )
        .bind(role)
        .fetch_one(&su)
        .await
        .map_err(|e| format!("role {role} missing: {e}"))?;

        let rolsuper: bool = row.get("rolsuper");
        let rolbypassrls: bool = row.get("rolbypassrls");
        let rolcreatedb: bool = row.get("rolcreatedb");
        let rolcreaterole: bool = row.get("rolcreaterole");
        let rolcanlogin: bool = row.get("rolcanlogin");
        let rolreplication: bool = row.get("rolreplication");

        assert!(!rolsuper, "{role} must have rolsuper=false");
        assert!(!rolbypassrls, "{role} must have rolbypassrls=false");
        assert!(!rolcreatedb, "{role} must have rolcreatedb=false");
        assert!(!rolcreaterole, "{role} must have rolcreaterole=false");
        assert_eq!(rolcanlogin, expect_login, "{role} rolcanlogin mismatch");
        assert_eq!(
            rolreplication, expect_repl,
            "{role} rolreplication mismatch"
        );
    }

    // 2. Effective memberships
    for (member, parent) in [
        ("aifina_runtime", "axioma_app"),
        ("aifina_worker", "axioma_app"),
        ("aifina_migrator", "aifina_owner"),
        ("aifina_migrator", "axioma_ledger_guard"),
    ] {
        let is_member: bool = sqlx::query_scalar("SELECT pg_has_role($1, $2, 'MEMBER')")
            .bind(member)
            .bind(parent)
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
        assert!(is_member, "{member} must be member of {parent}");
    }

    async fn assert_role_settings(
        su: &PgPool,
        role: &str,
        expected: &[&str],
    ) -> Result<(), String> {
        let settings: Vec<String> = sqlx::query_scalar(
            "SELECT s.setconfig
             FROM pg_db_role_setting s
             JOIN pg_roles r ON r.oid = s.setrole
             WHERE r.rolname = $1 AND s.setdatabase = 0",
        )
        .bind(role)
        .fetch_one(su)
        .await
        .map_err(|e| format!("missing settings for {role}: {e}"))?;
        for needle in expected {
            assert!(
                settings.iter().any(|s| s == needle),
                "role {role} missing setting `{needle}` in {settings:?}"
            );
        }
        Ok(())
    }

    assert_role_settings(
        &su,
        "aifina_runtime",
        &[
            "TimeZone=UTC",
            "jit=off",
            "transaction_timeout=15s",
            "statement_timeout=5s",
            "idle_in_transaction_session_timeout=10s",
            "lock_timeout=2s",
            "temp_file_limit=256MB",
            "search_path=public, axioma, ext",
        ],
    )
    .await?;

    assert_role_settings(
        &su,
        "aifina_worker",
        &[
            "TimeZone=UTC",
            "jit=off",
            "transaction_timeout=120s",
            "statement_timeout=30s",
            "idle_in_transaction_session_timeout=15s",
            "lock_timeout=2s",
            "temp_file_limit=512MB",
            "search_path=public, axioma, ext",
        ],
    )
    .await?;

    assert_role_settings(
        &su,
        "aifina_cp_runtime",
        &[
            "TimeZone=UTC",
            "jit=off",
            "transaction_timeout=10s",
            "statement_timeout=3s",
            "lock_timeout=2s",
        ],
    )
    .await?;

    assert_role_settings(
        &su,
        "aifina_migrator",
        &["TimeZone=UTC", "lock_timeout=5s", "statement_timeout=300s"],
    )
    .await?;

    // 4. Reject migration-enabled HTTP/worker/RO/CP profiles BEFORE checkout
    for bad_profile in [
        PoolProfile::HttpOltp,
        PoolProfile::BackgroundWorker,
        PoolProfile::ReadOnlyStandby,
        PoolProfile::ControlPlaneRuntime,
    ] {
        let res = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: format!(
                "postgres://{}:pw@127.0.0.1:1/db",
                aifina_store_pg::pool_factory::aifina_pg_roles().expected_role(bad_profile)
            ),
            profile: bad_profile,
            max_connections: 4,
            acquire_timeout_ms: 500,
            enable_migrations: true,
        })
        .await;
        assert!(
            matches!(res, Err(PgStoreError::MigrationsForbiddenOnRuntimePool)),
            "profile {bad_profile:?} with enable_migrations=true must fail before checkout"
        );
    }

    // 5. Major 6: Reject mismatched login role per PoolProfile BEFORE checkout!
    for (profile, wrong_user) in [
        (PoolProfile::HttpOltp, "postgres"),
        (PoolProfile::HttpOltp, "aifina_worker"),
        (PoolProfile::BackgroundWorker, "aifina_runtime"),
        (PoolProfile::ReadOnlyStandby, "aifina_worker"),
        (PoolProfile::ControlPlaneRuntime, "aifina_runtime"),
        (PoolProfile::DirectMigrator, "postgres"),
    ] {
        let res = DataPlanePoolFactory::connect(&PoolFactoryConfig {
            dsn: format!("postgres://{wrong_user}:pw@127.0.0.1:5432/db"),
            profile,
            max_connections: 2,
            acquire_timeout_ms: 500,
            enable_migrations: false,
        })
        .await;
        assert!(
            matches!(res, Err(PgStoreError::InvalidPoolRole(_))),
            "profile {profile:?} must reject wrong login role `{wrong_user}`"
        );
    }

    Ok(())
}
