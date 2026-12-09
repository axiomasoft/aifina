use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PgPool,
    TenantPrologueCtx, TenantTx, TenantTxPrologue, adapters::ru_vat,
    apply_data_plane_p23_migrations,
};
use aifina_testkit::{metadata_database, tax_history, vat_scenario::fixtures};
use sqlx::AssertSqlSafe;

#[path = "../../../aifina-testkit/fixtures/vat_advance/fixture.rs"]
mod fixture;
use fixture::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn owner() -> TenantPrologueCtx {
    TenantPrologueCtx {
        tenant_id: "ten_01J00000000000000000000001".into(),
        org_id: fixtures::P41_ORG_ID.into(),
        actor_id: "usr_01J00000000000000000000001".into(),
        active_persona: "builtin.owner".into(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        sandbox: false,
        placement_epoch: 1,
    }
}

fn other_tenant() -> TenantPrologueCtx {
    TenantPrologueCtx {
        tenant_id: "ten_01J00000000000000000000999".into(),
        org_id: "org_01J00000000000000000000999".into(),
        ..owner()
    }
}

async fn populate(db: &PgPool, baseline: &str) -> TestResult {
    for sql in [
        baseline,
        DATA_PLANE_IDEMPOTENCY_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
        ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql.to_owned()))
            .execute(db)
            .await?;
    }
    metadata_database::seed_pg_org_and_accounts(
        db,
        &owner().tenant_id,
        fixtures::P41_ORG_ID,
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let other = other_tenant();
    metadata_database::seed_pg_org_and_accounts(
        db,
        &other.tenant_id,
        &other.org_id,
        1,
        "ACTIVE",
        false,
    )
    .await?;
    let mut tx = db.begin().await?;
    sqlx::query("SET LOCAL session_replication_role=replica")
        .execute(&mut *tx)
        .await?;
    for sql in [
        tax_history::seed(true),
        fixtures::seed_p41_tax_event_history_sql(true),
        HISTORY.into(),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&mut *tx).await?;
    }
    sqlx::raw_sql(include_str!(
        "../../sql/universal_journal/queries/backfill_deltas.sql"
    ))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    sqlx::query("UPDATE sys_org_local_epoch SET cdc_capture_on=true WHERE org_id=$1")
        .bind(fixtures::P41_ORG_ID)
        .execute(db)
        .await?;
    let mut tx = TenantTx::begin(db, TenantTxPrologue::write(owner())).await?;
    sqlx::query("UPDATE ru_vat_advance_ledger SET updated_at_ms=1400 WHERE open_item_id IS NOT NULL AND org_id=$1")
        .bind(fixtures::P41_ORG_ID).execute(tx.conn()).await?;
    tx.commit().await?;
    Ok(())
}

async fn evidence(db: &PgPool) -> TestResult<Vec<Vec<String>>> {
    let mut data = Vec::new();
    for sql in [
        tax_history::EVIDENCE,
        fixtures::P41_TAX_EVIDENCE,
        fixtures::P41_VAT_SNAPSHOT_EVIDENCE,
    ] {
        data.push(
            sqlx::query_scalar::<_, String>(AssertSqlSafe(sql.to_owned()))
                .fetch_all(db)
                .await?,
        );
    }
    assert_eq!(data[0].len(), 2);
    assert!(data[1][0].ends_with("/1000000/200000/RU:VAT:S3:L010:TAX"));
    assert!(data[2][0].ends_with("/2025-Q4/42000/true/10000/0/jrn_01J00000000000000000000001"));
    for table in [
        "ru_vat_advance_ledger",
        "fin_open_item",
        "ru_vat_invoice",
        "ru_vat_sales_book",
        "ru_vat_book_line_rate",
        "ru_vat_deduction_cap",
        "fin_entry_seal",
        "tax_ledger_entry",
        "tax_entry_tag",
        "tax_vat_170_proportion_snap",
        "sys_migration_cdc_log",
    ] {
        let sql = format!("SELECT to_jsonb(t)::text FROM {table} t ORDER BY 1");
        let rows = sqlx::query_scalar::<_, String>(AssertSqlSafe(sql))
            .fetch_all(db)
            .await?;
        assert!(!rows.is_empty(), "{table}");
        data.push(rows);
    }
    Ok(data)
}

const CATALOG: &str = "SELECT entry FROM (
 SELECT conname || ':' || pg_get_constraintdef(oid) || ':' || convalidated AS entry FROM pg_constraint WHERE conrelid='public.ru_vat_advance_ledger'::regclass
 UNION ALL SELECT indexdef FROM pg_indexes WHERE schemaname='public' AND tablename='ru_vat_advance_ledger'
 UNION ALL SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE tgrelid='public.ru_vat_advance_ledger'::regclass AND NOT tgisinternal
 UNION ALL SELECT concat_ws('/', policyname, roles::text,cmd,permissive,qual,with_check) FROM pg_policies WHERE schemaname='public' AND tablename='ru_vat_advance_ledger'
 UNION ALL SELECT concat_ws('/',relrowsecurity,relforcerowsecurity,relacl::text) FROM pg_class WHERE oid='public.ru_vat_advance_ledger'::regclass
 ) objects ORDER BY entry";

fn assert_sqlstate<T>(result: Result<T, sqlx::Error>, expected: &str) -> TestResult {
    let err = result
        .err()
        .ok_or("database unexpectedly accepted the write")?;
    assert_eq!(
        err.as_database_error().and_then(|e| e.code()).as_deref(),
        Some(expected),
        "{err}"
    );
    Ok(())
}

async fn values(db: &PgPool, old: bool) -> TestResult {
    for (kind, item, original, open) in INVALID {
        let mut tx = TenantTx::begin(db, TenantTxPrologue::write(owner())).await?;
        let result = sqlx::query(INSERT_LOT)
            .bind(kind)
            .bind(item)
            .bind(original)
            .bind(open)
            .bind("A-3")
            .execute(tx.conn())
            .await;
        assert_sqlstate(result, "23514")?;
        tx.rollback().await?;
    }
    let mut tx = TenantTx::begin(db, TenantTxPrologue::write(owner())).await?;
    let result = sqlx::query(ZERO_CAP).execute(tx.conn()).await;
    assert_sqlstate(result, "23514")?;
    tx.rollback().await?;
    let mut tx = TenantTx::begin(db, TenantTxPrologue::write(owner())).await?;
    let insert = |invoice| {
        sqlx::query(INSERT_LOT)
            .bind(RECEIVED)
            .bind(ITEM)
            .bind(0_i64)
            .bind(0_i64)
            .bind(invoice)
    };
    let zero = insert("A-3").execute(tx.conn()).await;
    if old {
        assert_sqlstate(zero, "23514")?;
    } else {
        assert_eq!(zero?.rows_affected(), 1);
        let row: (i64,i64,i64,Option<String>) = sqlx::query_as("SELECT l.orig_vat_minor,l.open_vat_minor,i.orig_amount_minor,i.vat_entry_id
            FROM ru_vat_advance_ledger l JOIN fin_open_item i ON (i.org_id,i.id)=(l.org_id,l.open_item_id) WHERE l.orig_vat_minor=0").fetch_one(tx.conn()).await?;
        assert_eq!(row, (0, 0, 1, None));
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM sys_migration_cdc_log WHERE table_name='ru_vat_advance_ledger' AND op_kind='I'").fetch_one(tx.conn()).await?,1);
        let result = insert("A-4").execute(tx.conn()).await;
        assert_sqlstate(result, "23505")?;
    }
    tx.rollback().await?;
    Ok(())
}

async fn reject_policy_drift(db: &PgPool) -> TestResult {
    for (policy, clause) in [
        ("axg_tenant", "USING"),
        ("axg_tenant", "WITH CHECK"),
        ("axg_guard_tenant", "USING"),
        ("axg_scope_update", "WITH CHECK"),
    ] {
        let predicate: String = sqlx::query_scalar(
            "SELECT CASE WHEN $2='USING' THEN qual ELSE with_check END
             FROM pg_catalog.pg_policies WHERE schemaname='public'
             AND tablename='ru_vat_advance_ledger' AND policyname=$1",
        )
        .bind(policy)
        .bind(clause)
        .fetch_one(db)
        .await?;
        let alter = format!("ALTER POLICY {policy} ON public.ru_vat_advance_ledger {clause}");
        sqlx::query(AssertSqlSafe(format!("{alter} (false)")))
            .execute(db)
            .await?;
        let drifted = sqlx::query_scalar::<_, String>(CATALOG)
            .fetch_all(db)
            .await?;
        let err = ru_vat::migrate(db)
            .await
            .err()
            .ok_or("policy drift accepted")?;
        assert!(
            err.to_string()
                .contains("Unexpected ru_vat_advance_ledger FORCE RLS catalog"),
            "{err}"
        );
        assert_eq!(
            sqlx::query_scalar::<_, String>(CATALOG)
                .fetch_all(db)
                .await?,
            drifted
        );
        sqlx::query(AssertSqlSafe(format!("{alter} ({predicate})")))
            .execute(db)
            .await?;
    }
    Ok(())
}

async fn exercise(admin_dsn: &str, runtime_dsn: &str, old: bool) -> TestResult<Vec<String>> {
    let db = PgPool::connect(admin_dsn).await?;
    let app = PgPool::connect(runtime_dsn).await?;
    let baseline = if old {
        deployed("pg")?
    } else {
        PG19_SDK_BASELINE_TABLES_RLS_SQL.into()
    };
    populate(&db, &baseline).await?;
    // A site-specific grant and check must survive both startup passes.
    sqlx::raw_sql(
        "GRANT REFERENCES ON public.ru_vat_advance_ledger TO aifina_worker;
        ALTER TABLE public.ru_vat_advance_ledger ADD CHECK (updated_at_ms >= 0)",
    )
    .execute(&db)
    .await?;
    let before = evidence(&db).await?;
    let catalog = sqlx::query_scalar::<_, String>(CATALOG)
        .fetch_all(&db)
        .await?;
    values(&app, old).await?;
    reject_policy_drift(&db).await?;
    if old {
        // Fail between ADD NOT VALID and VALIDATE.
        sqlx::raw_sql("CREATE FUNCTION fail_advance_upgrade() RETURNS event_trigger LANGUAGE plpgsql AS $$
            BEGIN IF EXISTS(SELECT 1 FROM pg_constraint WHERE conrelid='public.ru_vat_advance_ledger'::regclass
                AND conname='ru_vat_advance_original_check' AND NOT convalidated) THEN RAISE EXCEPTION 'injected CHECK failure'; END IF; END $$;
            CREATE EVENT TRIGGER fail_advance_upgrade ON ddl_command_end WHEN TAG IN ('ALTER TABLE') EXECUTE FUNCTION fail_advance_upgrade()").execute(&db).await?;
        let err = ru_vat::migrate(&db)
            .await
            .err()
            .ok_or("injected migration failure was ignored")?;
        assert!(err.to_string().contains("injected CHECK failure"), "{err}");
        assert_eq!(
            sqlx::query_scalar::<_, String>(CATALOG)
                .fetch_all(&db)
                .await?,
            catalog
        );
        assert_eq!(evidence(&db).await?, before);
        sqlx::query("DROP EVENT TRIGGER fail_advance_upgrade")
            .execute(&db)
            .await?;
    }
    apply_data_plane_p23_migrations(&db).await?;
    apply_data_plane_p23_migrations(&db).await?;
    app.close().await;
    db.close().await;
    let db = PgPool::connect(admin_dsn).await?;
    let app = PgPool::connect(runtime_dsn).await?;
    assert_eq!(evidence(&db).await?, before);
    values(&app, false).await?;
    let installed = sqlx::query_scalar::<_, String>(CATALOG)
        .fetch_all(&db)
        .await?;
    for original in catalog
        .iter()
        .filter(|s| !s.starts_with("ru_vat_advance_ledger_orig_vat_minor_check:"))
    {
        assert!(installed.contains(original), "{original}");
    }
    let mut tx = TenantTx::begin(&app, TenantTxPrologue::write(other_tenant())).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM ru_vat_advance_ledger")
            .fetch_one(tx.conn())
            .await?,
        0
    );
    let result = sqlx::query("INSERT INTO ru_vat_advance_ledger(id,org_id,ledger_kind,vat_invoice_id,open_item_id,party_id,orig_vat_minor,open_vat_minor,updated_at_ms)
        VALUES('tax_01J00000000000000000000093',$1,'RECEIVED_76AV','tax_01J00000000000000000000093',$2,$3,0,0,1300)")
        .bind(fixtures::P41_ORG_ID).bind(ITEM).bind(fixtures::P41_PARTY_ID).execute(tx.conn()) .await;
    assert_sqlstate(result, "42501")?;
    tx.rollback().await?;
    db.close().await;
    app.close().await;
    Ok(installed)
}

#[tokio::test]
async fn advance_constraints_preserve_deployed_history_and_paired_policies() -> TestResult {
    let mut catalogs = Vec::new();
    for (name, old) in [("advance_upgrade", true), ("advance_fresh", false)] {
        let pg = super::isolation_database(name).await?;
        catalogs.push(
            exercise(
                &pg.dsn(name, "postgres", "aifina_test_admin"),
                &pg.dsn(name, "aifina_runtime", "aifina_rt_pw"),
                old,
            )
            .await?,
        );
    }
    assert_eq!(catalogs[0], catalogs[1]);
    Ok(())
}
