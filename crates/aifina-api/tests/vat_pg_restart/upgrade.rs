use super::{HISTORY_DB, TestRes, ctx, database, fixtures};
use aifina_core::{OrgId, TaxId, TenantId};
use aifina_store_pg::{
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PgPool, TenantPrologueCtx, TenantTx, TenantTxPrologue,
};
use sqlx::AssertSqlSafe;

pub(super) async fn check_purchase_lookup_indexes(pool: &PgPool) -> TestRes {
    for (column, index) in ["vat_invoice_id", "source_entry_id"]
        .into_iter()
        .zip(fixtures::PURCHASE_LOOKUP_INDEXES)
    {
        let definition = sqlx::query_scalar::<_, String>(
            "SELECT pg_get_indexdef(i.indexrelid) FROM pg_index i
             WHERE i.indrelid='public.ru_vat_purchase_book'::regclass
               AND i.indexrelid=to_regclass('public.' || $1)
               AND i.indisvalid AND i.indisready AND i.indislive AND i.indpred IS NULL",
        )
        .bind(index)
        .fetch_one(pool)
        .await?;
        assert!(
            definition.starts_with("CREATE INDEX ")
                && definition.ends_with(&format!("USING btree (org_id, {column})")),
            "{definition}"
        );
    }
    Ok(())
}

pub(super) async fn reopen_predecessor_upgrade(pg: &aifina_testkit::TestPg19) -> TestRes<PgPool> {
    use aifina_store_pg::adapters::ru_vat;
    use aifina_testkit::tax_history;
    let dsn = pg.dsn(HISTORY_DB, "postgres", "metadata_admin");
    let pool = PgPool::connect(&dsn).await?;
    for sql in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql").to_owned(),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL.to_owned(),
        fixtures::predecessor_p41_schema(true)?.0,
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL.to_owned(),
        aifina_store_pg::ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL.to_owned(),
    ] {
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(&pool).await?;
    }
    let p41_ten = "ten_01J00000000000000000000001";
    database::seed_pg_org_and_accounts(&pool, p41_ten, fixtures::P41_ORG_ID, 1, "ACTIVE", false)
        .await?;
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(tax_history::seed(true)))
        .execute(&mut *tx)
        .await?;
    sqlx::raw_sql(AssertSqlSafe(fixtures::seed_p41_tax_event_history_sql(
        true,
    )))
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let b_gl = sqlx::query_scalar::<_, String>(tax_history::EVIDENCE)
        .fetch_all(&pool)
        .await?;
    let snapshot_objects = "SELECT indexdef FROM pg_indexes WHERE schemaname='public' AND tablename='tax_vat_170_proportion_snap'
        UNION ALL SELECT pg_get_triggerdef(oid) FROM pg_trigger WHERE NOT tgisinternal AND tgrelid='public.tax_vat_170_proportion_snap'::regclass
        UNION ALL SELECT conname || ' ' || pg_get_constraintdef(oid) FROM pg_constraint WHERE conrelid='public.tax_vat_170_proportion_snap'::regclass
            AND conname NOT IN ('tax_vat_170_proportion_snap_check','vat_170_elected_barrier')
        UNION ALL SELECT concat_ws(' ',policyname,roles::text,cmd,permissive,qual,with_check) FROM pg_policies
            WHERE schemaname='public' AND tablename='tax_vat_170_proportion_snap'
        UNION ALL SELECT concat_ws(' ',relrowsecurity,relforcerowsecurity) FROM pg_class WHERE oid='public.tax_vat_170_proportion_snap'::regclass";
    let previous_objects = sqlx::query_scalar::<_, String>(snapshot_objects)
        .fetch_all(&pool)
        .await?;
    assert!(
        previous_objects
            .iter()
            .any(|ddl| ddl.contains("tax_vat_170_run_period_uq"))
    );
    let b_p41 = sqlx::query_scalar::<_, String>(fixtures::P41_TAX_EVIDENCE)
        .fetch_all(&pool)
        .await?;
    let previous_snap = sqlx::query_scalar::<_, String>(fixtures::P41_VAT_SNAPSHOT_EVIDENCE)
        .fetch_all(&pool)
        .await?;
    assert_eq!((b_gl.len(), b_p41.len(), previous_snap.len()), (2, 1, 1));
    sqlx::raw_sql(aifina_store_pg::DATA_PLANE_IDEMPOTENCY_DDL_SQL)
        .execute(&pool)
        .await?;
    aifina_store_pg::apply_data_plane_p23_migrations(&pool).await?;
    install_missing_baseline_tables(&pool).await?;
    // The older P4.2 release already has the books, but neither lookup index.
    for index in fixtures::PURCHASE_LOOKUP_INDEXES {
        sqlx::query(AssertSqlSafe(format!("DROP INDEX public.{index}")))
            .execute(&pool)
            .await?;
    }
    ru_vat::migrate(&pool).await?;
    pool.close().await;

    let pool2 = PgPool::connect(&dsn).await?;
    check_purchase_lookup_indexes(&pool2).await?;
    let installed_objects = sqlx::query_scalar::<_, String>(snapshot_objects)
        .fetch_all(&pool2)
        .await?;
    for previous in previous_objects {
        assert!(
            installed_objects.contains(&previous),
            "lost snapshot object {previous:?}"
        );
    }
    assert_eq!(
        sqlx::query_scalar::<_, String>(fixtures::P41_VAT_SNAPSHOT_EVIDENCE)
            .fetch_all(&pool2)
            .await?,
        previous_snap
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(tax_history::EVIDENCE)
            .fetch_all(&pool2)
            .await?,
        b_gl
    );
    assert_eq!(
        sqlx::query_scalar::<_, String>(fixtures::P41_TAX_EVIDENCE)
            .fetch_all(&pool2)
            .await?,
        b_p41
    );
    let cnt: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM information_schema.tables WHERE table_schema='public' AND table_name = ANY($1)").bind(&fixtures::RU_VAT_TABLES[..]).fetch_one(&pool2).await?;
    assert_eq!(cnt, i64::try_from(fixtures::RU_VAT_TABLES.len())?);
    let mut hc = ctx();
    (hc.tenant_id, hc.org_id) = (
        TenantId::parse(p41_ten)?,
        OrgId::parse(fixtures::P41_ORG_ID)?,
    );
    let app_hist =
        PgPool::connect(&pg.dsn(HISTORY_DB, "aifina_runtime", "metadata_runtime")).await?;
    let mut htx = TenantTx::begin(
        &app_hist,
        TenantTxPrologue::write(TenantPrologueCtx::from_tenant_ctx(
            &hc, 1, "*", false, false,
        )?),
    )
    .await?;
    sqlx::query("INSERT INTO public.ru_vat_invoice(id,org_id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,counterparty_id,line_5_payment_docs_jcs,line_5a_shipping_docs_jcs,line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms) VALUES($1,$2,$3,'ISSUED','SHIPMENT_UPD1','P41-MIG-1','2025-12-20',0,$4,'[]','[]','[]','RUB',1000000,200000,1200000,FALSE,2000)")
        .bind(TaxId::generate().as_str()).bind(fixtures::P41_ORG_ID).bind(fixtures::P41_EVENT_ID).bind(fixtures::P41_PARTY_ID).execute(htx.conn()).await?;
    htx.commit().await?;
    app_hist.close().await;
    Ok(pool2)
}

/// The online transfer exports every MIGRATION_TABLE_DAG table, but this predecessor schema
/// predates erp-sdk v2 tables such as party_identifiers that only the SDK baseline (0003)
/// creates. The whole baseline cannot replay over the predecessor (its older columns differ),
/// so every absent table gets its own baseline section, in the baseline's dependency order,
/// as a fresh deployment has it.
async fn install_missing_baseline_tables(pool: &PgPool) -> TestRes {
    const MARK: &str = "-- Table: public.";
    let baseline = aifina_store_pg::PG19_SDK_BASELINE_TABLES_RLS_SQL;
    for section in baseline.split(MARK).skip(1) {
        let table = section.lines().next().unwrap_or_default().trim();
        let present: bool = sqlx::query_scalar("SELECT to_regclass('public.' || $1) IS NOT NULL")
            .bind(table)
            .fetch_one(pool)
            .await?;
        if !present {
            sqlx::raw_sql(AssertSqlSafe(format!("{MARK}{section}")))
                .execute(pool)
                .await
                .map_err(|e| format!("{table}: {e}"))?;
        }
    }
    Ok(())
}
