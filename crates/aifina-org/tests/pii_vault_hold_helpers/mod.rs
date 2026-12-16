//! Shared PG 19.0 (`postgres:19.0-trixie` via application role `aifina_runtime`), SQLite 3.54
//! `STRICT`, and custody/renderer fixtures for P2.5 Dual-DB integration tests.
#![allow(dead_code)]

pub(crate) mod storage_guards;

use std::str::FromStr;
use std::sync::Arc;

use aifina_core::{ActorId, ActorKind, OrgId, SessionId};
use aifina_org::pii_vault::{
    PiiVaultAuthzContext, Rkn179EntityDetails, Rkn179Signer, Rkn179SignerEvidenceMode,
};
use aifina_org::{PG19_PII_VAULT_DDL, SQLITE_STRICT_HIERARCHY_DDL, SQLITE_STRICT_PII_VAULT_DDL};
use aifina_ports::HumanActorProof;
use aifina_store_pg::{PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL};
use aifina_store_sqlite::pii_vault_sqlite::SqlitePiiVaultStore;
use aifina_store_sqlite::rusqlite::Connection;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

#[path = "../support/postgres.rs"]
mod postgres;

pub(crate) fn shared_pg19_pii() -> Result<postgres::TestConnections, String> {
    postgres::connections("aifina_p25_test", "aifina_rt_pw")
}

pub(crate) async fn connect_pg(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn bootstrap_pg19_pii_vault(
    pg: &postgres::TestConnections,
) -> Result<(PgPool, PgPool), String> {
    let su = connect_pg(&pg.superuser_dsn).await?;
    let pws = "ALTER ROLE aifina_migrator WITH PASSWORD 'aifina_mig_pw'; \
               ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_rt_pw'; \
               ALTER ROLE aifina_worker WITH PASSWORD 'aifina_wrk_pw'; \
               ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
               ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";
    for ddl in [
        CLUSTER_INIT_SQL,
        pws,
        PG19_8GUC_AND_PAIRED_RLS_DDL_SQL,
        PG19_SDK_BASELINE_TABLES_RLS_SQL,
        PG19_PII_VAULT_DDL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| format!("PG19 bootstrap DDL failed: {e}"))?;
    }
    let rt = connect_pg(&pg.runtime_dsn).await?;
    Ok((su, rt))
}

pub(crate) async fn seed_pg_org(su: &PgPool, org_id: &str, tenant_id: &str) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO public.ref_currency
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ($1, 1000, 'P2.5 Test Org', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(org_id)
    .bind(tenant_id)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn build_sqlite_vault_store(org_id: &str) -> Result<Arc<SqlitePiiVaultStore>, String> {
    let conn = Connection::open_in_memory().map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_STRICT_HIERARCHY_DDL)
        .map_err(|e| e.to_string())?;
    conn.execute_batch(SQLITE_STRICT_PII_VAULT_DDL)
        .map_err(|e| e.to_string())?;
    conn.execute(
        "INSERT OR IGNORE INTO core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency)
         VALUES (?1, 1000, 'SQLite Org', 'RU', 'RUB')",
        [org_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(Arc::new(
        SqlitePiiVaultStore::new(conn).map_err(|e| e.to_string())?,
    ))
}

pub(crate) fn human_authz(
    org_id: &OrgId,
    actor_str: &str,
    now_secs: i64,
    with_mfa: bool,
) -> Result<PiiVaultAuthzContext, String> {
    let actor = ActorId::parse(actor_str).map_err(|e| e.to_string())?;
    let session = SessionId::parse("ses_01J00000000000000000000011").map_err(|e| e.to_string())?;
    let human_proof = with_mfa.then(|| HumanActorProof {
        actor_user_id: actor.clone(),
        session_id: session,
        proof_token: format!("mfa-token-{actor_str}-{now_secs}"),
        issued_at_epoch_seconds: now_secs,
        max_age_seconds: 300,
    });
    Ok(PiiVaultAuthzContext {
        org_id: org_id.clone(),
        actor_id: actor_str.to_owned(),
        actor_kind: ActorKind::Human,
        can_read_subject: true,
        can_read_statutory_archive: true,
        can_shred_subject: true,
        human_proof,
        now_epoch_secs: now_secs,
    })
}

pub(crate) fn default_operator() -> Rkn179EntityDetails {
    Rkn179EntityDetails {
        legal_name: "ООО \"Тест Оператор ПДн\"".to_owned(),
        inn: "7707083893".to_owned(),
        address: "123112, г. Москва, ул. Тестовая, д. 1".to_owned(),
    }
}

pub(crate) fn default_signers(
    actor_id: &str,
    name: Option<&str>,
    verifying_key: &ed25519_dalek::VerifyingKey,
) -> Vec<Rkn179Signer> {
    vec![Rkn179Signer::from_verifying_key(
        actor_id,
        name.map(ToOwned::to_owned),
        "Ответственный за организацию обработки ПДн",
        verifying_key,
    )]
}

pub(crate) fn default_signer_mode() -> Rkn179SignerEvidenceMode {
    Rkn179SignerEvidenceMode::PseudonymousOfficialRoleId
}

#[allow(dead_code)]
pub(crate) fn now_utc_secs() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1_760_000_000, |d| d.as_secs()),
    )
    .unwrap_or(1_760_000_000)
}

#[allow(dead_code)]
pub(crate) fn make_cas(tag: &str) -> Result<Arc<dyn aifina_ports::FileCustodyPort>, String> {
    let dir = std::env::temp_dir().join(format!("aifina-p25-cas-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let cas = aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter::new(
        dir,
        zeroize::Zeroizing::new([0x55u8; 32]),
    )
    .map_err(|e| e.to_string())?;
    Ok(Arc::new(cas))
}

#[allow(dead_code)]
pub(crate) fn test_human_tenant_ctx(
    tenant_id: &str,
    org_id: &str,
    actor_id: &str,
) -> Result<aifina_core::TenantCtx, String> {
    Ok(aifina_core::TenantCtx {
        tenant_id: aifina_core::TenantId::parse(tenant_id).map_err(|e| e.to_string())?,
        org_id: OrgId::parse(org_id).map_err(|e| e.to_string())?,
        actor_id: ActorId::parse(actor_id).map_err(|e| e.to_string())?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000301")
            .map_err(|e| e.to_string())?,
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: aifina_core::CommandReceiptId::parse("cmd_01J00000000000000000000301")
            .map_err(|e| e.to_string())?,
        visible_direction_ids: "*".to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}
