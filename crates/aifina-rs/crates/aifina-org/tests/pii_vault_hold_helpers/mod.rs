//! Shared PG 19.0 (`postgres:19.0-trixie` via application role `aifina_runtime`), SQLite 3.54
//! `STRICT`, and custody/renderer fixtures for P2.5 Dual-DB integration tests.
#![allow(dead_code)]

use std::net::TcpListener;
use std::process::Command;
use std::str::FromStr;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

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
    include_str!("../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

/// Ephemeral PostgreSQL 19.0 Docker container shared across tests in a binary.
pub(crate) struct Pg19Harness {
    container_name: Option<String>,
    pub superuser_dsn: String,
    pub runtime_dsn: String,
}

impl Drop for Pg19Harness {
    fn drop(&mut self) {
        if let Some(name) = &self.container_name {
            let _ = Command::new("docker").args(["rm", "-f", name]).output();
        }
    }
}

pub(crate) fn shared_pg19_pii() -> Result<Arc<Pg19Harness>, String> {
    static CELL: OnceLock<Mutex<Weak<Pg19Harness>>> = OnceLock::new();
    let lock = CELL.get_or_init(|| Mutex::new(Weak::new()));
    let mut guard = lock.lock().map_err(|_| "pg19 mutex poisoned".to_owned())?;
    if let Some(existing) = guard.upgrade() {
        return Ok(existing);
    }

    if let (Ok(su), Ok(rt)) = (
        std::env::var("AIFINA_PG19_TEST_SUPERUSER_DSN"),
        std::env::var("AIFINA_PG19_TEST_RUNTIME_DSN"),
    ) {
        let inst = Arc::new(Pg19Harness {
            container_name: None,
            superuser_dsn: su,
            runtime_dsn: rt,
        });
        *guard = Arc::downgrade(&inst);
        return Ok(inst);
    }

    let listener = TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    drop(listener);

    let cname = format!("aifina-p25-pg19-{}", std::process::id());
    let _ = Command::new("docker").args(["rm", "-f", &cname]).output();
    let out = Command::new("docker")
        .args([
            "run",
            "-d",
            "--rm",
            "--name",
            &cname,
            "-e",
            "POSTGRES_PASSWORD=aifina_test_pw",
            "-e",
            "POSTGRES_DB=aifina_p25_test",
            "-p",
            &format!("127.0.0.1:{port}:5432"),
            "postgres:19.0-trixie",
            "postgres",
            "-c",
            "password_encryption=scram-sha-256",
            "-c",
            "timezone=UTC",
        ])
        .output()
        .map_err(|e| format!("docker run pg19 failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "docker run failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }

    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let probe = Command::new("docker")
            .args([
                "exec",
                &cname,
                "psql",
                "-U",
                "postgres",
                "-d",
                "aifina_p25_test",
                "-c",
                "SELECT 1",
            ])
            .output();
        if matches!(probe, Ok(o) if o.status.success())
            && std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
        {
            break;
        }
        if Instant::now() >= deadline {
            let _ = Command::new("docker").args(["rm", "-f", &cname]).output();
            return Err("timed out waiting for pg19 container".to_owned());
        }
        std::thread::sleep(Duration::from_millis(250));
    }

    let inst = Arc::new(Pg19Harness {
        container_name: Some(cname),
        superuser_dsn: format!(
            "postgres://postgres:aifina_test_pw@127.0.0.1:{port}/aifina_p25_test"
        ),
        runtime_dsn: format!(
            "postgres://aifina_runtime:aifina_rt_pw@127.0.0.1:{port}/aifina_p25_test"
        ),
    });
    *guard = Arc::downgrade(&inst);
    Ok(inst)
}

pub(crate) async fn connect_pg(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(8)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

pub(crate) async fn bootstrap_pg19_pii_vault(pg: &Pg19Harness) -> Result<(PgPool, PgPool), String> {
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

pub(crate) fn default_signers(actor_id: &str, name: Option<&str>) -> Vec<Rkn179Signer> {
    vec![Rkn179Signer {
        actor_id: actor_id.to_owned(),
        position: "Ответственный за организацию обработки ПДн".to_owned(),
        controlled_pdf_display_name: name.map(ToOwned::to_owned),
        certificate_thumbprint: format!("CERT-GOST-{actor_id}"),
    }]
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
    })
}

pub(crate) struct PgGuardCheckCtx<'a> {
    pub(crate) ten_id: &'a str,
    pub(crate) org_a: &'a str,
    pub(crate) org_b: &'a str,
    pub(crate) actor_a: &'a str,
    pub(crate) subject_id: &'a str,
    pub(crate) opt_key_id: &'a str,
}

pub(crate) async fn verify_pg19_worm_view_and_slot_guards(
    su: &PgPool,
    rt: &PgPool,
    ctx: PgGuardCheckCtx<'_>,
) -> Result<(), String> {
    let PgGuardCheckCtx {
        ten_id,
        org_a,
        org_b,
        actor_a,
        subject_id,
        opt_key_id,
    } = ctx;
    use aifina_store_pg::{TenantPrologueCtx, TenantTx, TenantTxPrologue};
    use sqlx::Row;

    // 1. PG19 security_invoker view `pii_destruction_act`: org_a sees >=1 row, org_b sees 0 rows via `aifina_runtime`!
    let count_a: i64 = {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::read(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let row = sqlx::query("SELECT COUNT(*)::BIGINT AS cnt FROM public.pii_destruction_act")
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
        let c: i64 = row.try_get("cnt").map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        c
    };
    assert!(
        count_a >= 1,
        "org_a must see its own act via security_invoker view"
    );

    let count_b: i64 = {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::read(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_b.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let row = sqlx::query("SELECT COUNT(*)::BIGINT AS cnt FROM public.pii_destruction_act")
            .fetch_one(tx.conn())
            .await
            .map_err(|e| e.to_string())?;
        let c: i64 = row.try_get("cnt").map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        c
    };
    assert_eq!(
        count_b, 0,
        "org_b MUST see 0 rows via security_invoker view"
    );

    // 2. Slot-to-payload composite FK blocks binding CORE_PII cipher to OPT_OPERATIONAL_DEK key_id!
    {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let bad_slot = sqlx::query(
            "UPDATE public.pii_vault_cipher SET key_id = $1
             WHERE org_id = $2 AND subject_id = $3 AND cipher_slot = 'CORE_PII'",
        )
        .bind(opt_key_id)
        .bind(org_a)
        .bind(subject_id)
        .execute(tx.conn())
        .await;
        assert!(
            bad_slot.is_err(),
            "PG19 composite FK must reject slot-to-payload mismatch"
        );
        tx.rollback().await.map_err(|e| e.to_string())?;
    }

    // 3. PG19 WORM triggers reject UPDATE, DELETE, and TRUNCATE on `pii_vault_destruction_act`!
    {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let upd = sqlx::query(
            "UPDATE public.pii_vault_destruction_act SET act_number = 'TAMPERED' WHERE org_id = $1",
        )
        .bind(org_a)
        .execute(tx.conn())
        .await;
        assert!(upd.is_err(), "PG19 WORM must reject act UPDATE");
        tx.rollback().await.map_err(|e| e.to_string())?;
    }
    {
        let mut tx = TenantTx::begin(
            rt,
            TenantTxPrologue::write(TenantPrologueCtx {
                tenant_id: ten_id.to_owned(),
                org_id: org_a.to_owned(),
                actor_id: actor_a.to_owned(),
                active_persona: "owner".to_owned(),
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
                sandbox: false,
                placement_epoch: 1,
            }),
        )
        .await
        .map_err(|e| e.to_string())?;
        let del = sqlx::query("DELETE FROM public.pii_vault_destruction_act WHERE org_id = $1")
            .bind(org_a)
            .execute(tx.conn())
            .await;
        assert!(del.is_err(), "PG19 WORM must reject act DELETE");
        tx.rollback().await.map_err(|e| e.to_string())?;
    }
    let trunc = sqlx::query("TRUNCATE TABLE public.pii_vault_destruction_act")
        .execute(su)
        .await;
    assert!(
        trunc.is_err(),
        "PG19 WORM trigger must reject TRUNCATE even as superuser"
    );

    Ok(())
}
