//! Run only during explicit installation against a dedicated loopback PG19 cluster.
use crate::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
    PG19_SDK_BASELINE_TABLES_RLS_SQL, TenantPrologueCtx, TenantTx, TenantTxPrologue,
    apply_control_plane_migrations, apply_data_plane_p23_migrations,
};
use aifina_core::{PrefixedUlid, TenantCtx};
use sqlx::{PgPool, postgres::PgConnectOptions};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

async fn migrate(port: u16, password: &str) -> Result<PgPool> {
    if password.is_empty() {
        return Err("empty installer password".into());
    }
    let opts = PgConnectOptions::new()
        .host("127.0.0.1")
        .port(port)
        .database("postgres")
        .username("postgres")
        .password(password);
    let pool = PgPool::connect_with(opts).await?;
    let version: String = sqlx::query_scalar("SHOW server_version_num")
        .fetch_one(&pool)
        .await?;
    if version.parse::<u32>()? / 10000 != 19 {
        return Err("PG19 required".into());
    }
    for sql in [
        include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql"),
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        PG19_SDK_BASELINE_TABLES_RLS_SQL,
        DATA_PLANE_IDEMPOTENCY_DDL_SQL,
    ] {
        sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
            .execute(&pool)
            .await?;
    }
    apply_control_plane_migrations(&pool).await?;
    apply_data_plane_p23_migrations(&pool).await?;
    crate::sdk_adapters::PgSdkAdapterBundle::apply_schema(&pool)
        .await
        .map_err(|e| format!("sdk domain storage migration failed: {}", e.detail))?;
    Ok(pool)
}

/// Local control plane roles in credential installation order.
pub const OFFICE_ROLES: [&str; 4] = [
    "aifina_runtime",
    "aifina_cp_runtime",
    "cp_entitlement_applier",
    "aifina_worker",
];

/// First placement in a dedicated local PG19 cluster.
pub struct OfficePlacement<'a> {
    /// Licensed instance serving as the local pod.
    pub instance: &'a str,
    /// Dedicated loopback endpoint.
    pub pg_port: u16,
    /// Organization display name.
    pub name: &'a str,
    /// Organization jurisdiction.
    pub jurisdiction: &'a str,
    /// ISO currency code.
    pub currency: &'a str,
    /// ISO currency number.
    pub numeric_code: &'a str,
    /// ISO currency precision.
    pub minor_exponent: i64,
}

/// Apply migrations, then commit a new placement, ledger and local epoch together.
/// Returns whether a new organization was created. Existing writer fences and lineage must survive installer retries.
pub async fn provision_office(
    o: OfficePlacement<'_>,
    ctx: &TenantCtx,
    admin: &str,
    passwords: &[String; 4],
    now: i64,
) -> Result<bool> {
    let db = migrate(o.pg_port, admin).await?;
    let scope = TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?;
    let mut tx = TenantTx::begin(&db, TenantTxPrologue::write(scope)).await?;
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan)
            VALUES($1,$2,$3,'STANDARD') ON CONFLICT DO NOTHING",
    )
    .bind(tenant)
    .bind(ctx.actor_id.as_str())
    .bind(o.name)
    .execute(tx.conn())
    .await?;
    sqlx::query("INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,region_code,odyssey_rw_endpoint,
            odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status)
            VALUES($1,'DEDICATED_DB','local',$2,$2,'local',1,'ONLINE_ACCEPTING') ON CONFLICT DO NOTHING")
            .bind(o.instance).bind(format!("127.0.0.1:{}",o.pg_port)).execute(tx.conn()).await?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name)
            VALUES($1,$2,$3,current_database()) ON CONFLICT DO NOTHING",
    )
    .bind(org)
    .bind(tenant)
    .bind(o.instance)
    .execute(tx.conn())
    .await?;
    sqlx::query("INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
            VALUES($1,$2,$3,$4,'HALF_UP','HALF_UP',$5) ON CONFLICT DO NOTHING")
            .bind(PrefixedUlid::generate("cur")?.as_str()).bind(o.currency).bind(o.numeric_code).bind(o.minor_exponent).bind(now)
            .execute(tx.conn()).await?;
    let created=sqlx::query("INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,tenant_account_id)
            VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING")
            .bind(org).bind(now).bind(o.name).bind(o.jurisdiction).bind(o.currency).bind(tenant).execute(tx.conn()).await?;
    if created.rows_affected() == 1 {
        let lineage = PrefixedUlid::generate("lin")?;
        sqlx::query("SELECT axioma.seed_org_authority_and_epoch($1,1,$2,$2,1,$3)")
            .bind(org)
            .bind(lineage.as_str())
            .bind(now)
            .execute(tx.conn())
            .await?;
        sqlx::query("SELECT aifina_cp.cp_register_authority_ledger($1,$2,1,$3,$3,'0')")
            .bind(org)
            .bind(o.instance)
            .bind(lineage.as_str())
            .execute(tx.conn())
            .await?;
        sqlx::query("INSERT INTO sys_tenant_sync_seq(org_id) VALUES($1)")
            .bind(org)
            .execute(tx.conn())
            .await?;
    }
    for (role, password) in OFFICE_ROLES.into_iter().zip(passwords) {
        let stmt: String =
            sqlx::query_scalar("SELECT format('ALTER ROLE %I PASSWORD %L',$1::text,$2::text)")
                .bind(role)
                .bind(password)
                .fetch_one(tx.conn())
                .await?;
        sqlx::query(sqlx::AssertSqlSafe(stmt))
            .execute(tx.conn())
            .await?;
    }
    tx.commit().await?;
    db.close().await;
    Ok(created.rows_affected() == 1)
}
