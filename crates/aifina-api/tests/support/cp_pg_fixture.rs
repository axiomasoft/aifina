//! Shared PG19 Control Plane fixture reusing `support/pg_database.rs`.
#[path = "pg_database.rs"]
mod pg_db;
use aifina_api::{ApiConfig, ApiState, OidcServerConfig, PgServerConfig};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::TenantCtx;
use aifina_store_pg::{
    PgPool, apply_data_plane_p26_licensing_migrations as lm, metadata_database::*,
};
pub(crate) use aifina_testkit::{human_ctx, license::*};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::VerifyingKey;
use pg_db::TestDatabase as Db;
use serde_json::json;
use std::path::Path;
pub(crate) use tokio_util::sync::CancellationToken;
pub(crate) type Res<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(crate) type Pools = (Db, PgPool, PgPool, PgPool);
pub(crate) async fn open_pg(n: &'static str, p: &str, c: &TenantCtx) -> Res<Pools> {
    let (db, su) = Db::create(n, true).await?;
    apply_dp_ddl(&su).await?;
    lm(&su).await?;
    const PW: &str = "ALTER ROLE cp_entitlement_applier WITH PASSWORD 'aifina_ap_pw';";
    sqlx::raw_sql(PW).execute(&su).await?;
    const Q: &str = "WITH a AS (INSERT INTO aifina_cp.cp_tenant_account(id,owner_identity_id,display_name,tier_plan) VALUES($1,$3,'T','PRO') ON CONFLICT DO NOTHING), b AS (INSERT INTO aifina_cp.cp_pod_catalog(pod_id,tier_kind,region_code,odyssey_rw_endpoint,odyssey_ro_endpoint,direct_pg_migrator_dsn_ref,capacity_max_orgs,status) VALUES($4,'DEDICATED_DB','ru-msk',$5,$5,'pg://m',100,'ONLINE_ACCEPTING') ON CONFLICT DO NOTHING) INSERT INTO aifina_cp.cp_tenant_placement(org_id,tenant_account_id,pod_id,db_name,placement_epoch,freeze_state) VALUES($2,$1,$4,$4,1,'ACTIVE') ON CONFLICT DO NOTHING";
    let (t, o, a) = (c.tenant_id.as_str(), c.org_id.as_str(), c.actor_id.as_str());
    let dp = db.dsn("aifina_runtime", "aifina_rt_pw");
    let q = sqlx::query(Q).bind(t).bind(o).bind(a);
    q.bind(p).bind(&dp).execute(&su).await?;
    seed_pg_org_and_accounts(&su, t, o, 1, "ACTIVE", false).await?;
    let rt = PgPool::connect(&db.dsn("aifina_cp_runtime", "aifina_cp_pw")).await?;
    let ap = PgPool::connect(&db.dsn("cp_entitlement_applier", "aifina_ap_pw")).await?;
    Ok((db, su, rt, ap))
}
pub(crate) async fn boot(
    db: &Db,
    (pod, dir, vk): (&str, &Path, VerifyingKey),
    oidc: OidcServerConfig,
    ctx: &TenantCtx,
    stop: CancellationToken,
) -> Res<ApiState> {
    for (f, b) in [("cp.key", 0xA1u8), ("pt.key", 0xA2u8)] {
        std::fs::write(dir.join(f), [b; 32])?;
    }
    let dp = db.dsn("aifina_runtime", "aifina_rt_pw");
    let keys = json!({"keys":{"axioma-lic-ed25519-2026-q4":B64.encode(vk.to_bytes())}});
    let ap_dsn = db.dsn("cp_entitlement_applier", "aifina_ap_pw");
    let cfg = PgServerConfig {
        cp_dsn: db.dsn("aifina_cp_runtime", "aifina_cp_pw"),
        cp_entitlement_applier_dsn: Some(ap_dsn),
        oidc,
        default_pod_id: Some(pod.into()),
        default_pod_rw_dsn: Some(dp.clone()),
        default_pod_ro_dsn: Some(dp),
        pii_retention_keyring_path: Some(dir.join("kr/r.jcs")),
        pii_db_data_dir: Some(dir.join("pg")),
        cp_authority_signing_key_path: Some(dir.join("cp.key")),
        axlic_verifying_keys_json: Some(keys.to_string()),
        partner_assertion_signing_key_path: Some(dir.join("pt.key")),
        ..PgServerConfig::default()
    };
    let s = ApiState::new_production_pg(ApiConfig::default(), cfg, stop).await?;
    s.enable_authority_enforcement(false);
    let a = UserRoleAssignment {
        id: format!("asn_{}", ctx.actor_id),
        org_id: ctx.org_id.clone(),
        user_id: ctx.actor_id.as_str().into(),
        role_id: "builtin.owner".into(),
        valid_from_secs: 0,
        valid_to_secs: None,
        granted_by: "usr_root".into(),
        grant_reason: "cp_test".into(),
    };
    s.authz.grant_role(a, SodGovernanceMode::SoloFasttrack)?;
    Ok(s)
}
