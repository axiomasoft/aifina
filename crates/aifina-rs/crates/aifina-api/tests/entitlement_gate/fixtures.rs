//! Shared PG 19 + Odyssey fixture, signed `.axlic` builder, and HTTP client helpers for P2.6 E2E.

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_api::{ApiConfig, ApiState, BearerSession, PgServerConfig, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ci::pg19_odyssey::IsolatedPg19WithOdyssey;
use aifina_core::{
    ActorId, ActorKind, OrgId, SessionId, TenantId, canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::HumanActorProof;
use aifina_store_pg::control_plane::PodStatus;
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PodCatalogEntry,
    PodTierKind, TenantAccountRecord, TenantPodRepo, apply_control_plane_migrations,
    apply_data_plane_p26_licensing_migrations,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use ed25519_dalek::{Signer as _, SigningKey};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{HeaderMap, Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

pub(crate) const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

pub(crate) const TEST_AXLIC_KEY_ID: &str = "axioma-lic-ed25519-2026-q4";
pub(crate) const TEST_AXLIC_SEED: [u8; 32] = *b"axioma-lic-ed25519-2026-q4-test1";
pub(crate) const TEST_CP_AUTH_SEED: [u8; 32] = *b"axioma-cp-auth-key-ed25519-p26-1";

pub(crate) fn now_utc_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1_760_000_000, |d| d.as_secs()),
    )
    .unwrap_or(1_760_000_000)
}

pub(crate) fn iso_from_epoch(secs: i64) -> String {
    jiff::Timestamp::from_second(secs)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_string()
}

pub(crate) async fn connect_raw(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    let mut last_err = String::new();
    for attempt in 0..10 {
        match PgPoolOptions::new()
            .max_connections(8)
            .connect_with(opts.clone())
            .await
        {
            Ok(pool)
                if sqlx::query_scalar::<_, i32>("SELECT 1")
                    .fetch_one(&pool)
                    .await
                    .is_ok() =>
            {
                return Ok(pool);
            }
            Ok(_) => last_err = "pg readiness probe failed".to_owned(),
            Err(e) => last_err = e.to_string(),
        }
        if attempt + 1 < 10 {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    Err(last_err)
}

pub(crate) struct P26PgHarness {
    pub(crate) pg: IsolatedPg19WithOdyssey,
    pub(crate) su: PgPool,
    pub(crate) pod_id: String,
    pub(crate) ten_id: TenantId,
    pub(crate) org_1: OrgId,
    pub(crate) org_2: OrgId,
    pub(crate) work_dir: std::path::PathBuf,
}

impl P26PgHarness {
    pub(crate) async fn start(tag: &str) -> Result<Self, String> {
        let pg = IsolatedPg19WithOdyssey::start(tag, "aifina_su_pw", "aifina_rt_pw")?;
        let db_name = pg
            .odyssey_runtime_dsn()
            .rsplit('/')
            .next()
            .unwrap_or(tag)
            .to_owned();
        let su = connect_raw(&pg.direct_dsn("postgres", &pg.super_pw)).await?;
        let pws = "ALTER ROLE aifina_migrator WITH PASSWORD 'aifina_mig_pw'; \
                   ALTER ROLE aifina_runtime WITH PASSWORD 'aifina_rt_pw'; \
                   ALTER ROLE aifina_worker WITH PASSWORD 'aifina_wrk_pw'; \
                   ALTER ROLE aifina_cp_runtime WITH PASSWORD 'aifina_cp_pw'; \
                   ALTER ROLE aifina_replicator WITH PASSWORD 'aifina_rep_pw';";
        for ddl in [CLUSTER_INIT_SQL, pws, PG19_8GUC_AND_PAIRED_RLS_DDL_SQL] {
            sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
                .execute(&su)
                .await
                .map_err(|e| e.to_string())?;
        }
        apply_control_plane_migrations(&su)
            .await
            .map_err(|e| e.to_string())?;
        for ddl in [
            PG19_SDK_BASELINE_TABLES_RLS_SQL,
            DATA_PLANE_IDEMPOTENCY_DDL_SQL,
            ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
            ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL,
            ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
        ] {
            sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
                .execute(&su)
                .await
                .map_err(|e| e.to_string())?;
        }
        apply_data_plane_p26_licensing_migrations(&su)
            .await
            .map_err(|e| e.to_string())?;

        let ten_id =
            TenantId::parse("ten_01J00000000000000000000701").map_err(|e| e.to_string())?;
        let org_1 = OrgId::parse("org_01J00000000000000000000701").map_err(|e| e.to_string())?;
        let org_2 = OrgId::parse("org_01J00000000000000000000702").map_err(|e| e.to_string())?;
        let pod_id = "pod_p26_prod_1".to_owned();

        TenantPodRepo::upsert_pod(
            &su,
            &PodCatalogEntry {
                pod_id: pod_id.clone(),
                tier_kind: PodTierKind::SharedPod,
                region_code: "ru-msk".to_owned(),
                odyssey_rw_endpoint: pg.odyssey_runtime_dsn(),
                odyssey_ro_endpoint: pg.odyssey_runtime_dsn(),
                direct_pg_migrator_dsn_ref: pg.direct_dsn("aifina_migrator", "aifina_mig_pw"),
                capacity_max_orgs: 100,
                active_orgs_count: 2,
                approx_journal_lines: 0,
                status: PodStatus::OnlineAccepting,
            },
        )
        .await
        .map_err(|e| e.to_string())?;
        TenantPodRepo::upsert_tenant_account(
            &su,
            &TenantAccountRecord {
                id: ten_id.to_string(),
                owner_identity_id: "usr_01J00000000000000000000701".to_owned(),
                external_flex_account_uuid: None,
                display_name: "P2.6 Test Account".to_owned(),
                tier_plan: "STANDARD".to_owned(),
                holding_affinity_hex: None,
            },
        )
        .await
        .map_err(|e| e.to_string())?;

        sqlx::query(
            "INSERT INTO public.ref_currency
             (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
             VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
             ON CONFLICT (code) DO NOTHING",
        )
        .execute(&su)
        .await
        .map_err(|e| e.to_string())?;

        for (idx, org) in [&org_1, &org_2].iter().enumerate() {
            let qr = if idx == 0 { 10i32 } else { 1i32 };
            sqlx::query(
                "INSERT INTO aifina_cp.cp_tenant_placement
                     (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
                 VALUES ($1, $2, $3, $4, 0, $5, 1, 'ACTIVE')
                 ON CONFLICT (org_id) DO NOTHING",
            )
            .bind(org.as_str())
            .bind(ten_id.as_str())
            .bind(&pod_id)
            .bind(&db_name)
            .bind(qr)
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;

            sqlx::query(
                "INSERT INTO public.core_organization
                 (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
                 VALUES ($1, 1000, $2, 'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}')
                 ON CONFLICT (id) DO NOTHING",
            )
            .bind(org.as_str())
            .bind(format!("Org {idx}"))
            .bind(ten_id.as_str())
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;

            sqlx::query(
                "INSERT INTO public.sys_org_local_epoch
                 (org_id, active_epoch, write_fenced, cdc_capture_on, effect_admission_open, updated_at)
                 VALUES ($1, 1, FALSE, FALSE, TRUE, 1000)
                 ON CONFLICT (org_id) DO NOTHING",
            )
            .bind(org.as_str())
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;

            sqlx::query(
                "INSERT INTO public.sys_runtime_lineage
                 (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
                 VALUES ($1, 'lin_p26_1', 'lin_p26_1', 1, 0, 'hlc_1', FALSE, 'CLEAN', 1000)
                 ON CONFLICT (org_id) DO NOTHING",
            )
            .bind(org.as_str())
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;
        }

        let work_dir =
            std::env::temp_dir().join(format!("aifina_p26_work_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&work_dir);
        std::fs::create_dir_all(work_dir.join("ext_kr")).map_err(|e| e.to_string())?;
        std::fs::write(work_dir.join("cp_auth.key"), hex::encode(TEST_CP_AUTH_SEED))
            .map_err(|e| e.to_string())?;
        std::fs::write(work_dir.join("partner_assertion.key"), "03".repeat(32))
            .map_err(|e| e.to_string())?;

        Ok(Self {
            pg,
            su,
            pod_id,
            ten_id,
            org_1,
            org_2,
            work_dir,
        })
    }

    pub(crate) fn pg_config(&self) -> PgServerConfig {
        let sk = SigningKey::from_bytes(&TEST_AXLIC_SEED);
        let pub_b64 = B64_STANDARD.encode(sk.verifying_key().to_bytes());
        let keys_json = json!({ "keys": { TEST_AXLIC_KEY_ID: pub_b64 } }).to_string();
        PgServerConfig {
            payroll_egress_config_path: None,
            cp_dsn: self.pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
            default_pod_id: Some(self.pod_id.clone()),
            default_pod_rw_dsn: Some(self.pg.odyssey_runtime_dsn()),
            default_pod_ro_dsn: Some(self.pg.odyssey_runtime_dsn()),
            default_pod_worker_dsn: Some(self.pg.direct_dsn("aifina_worker", "aifina_wrk_pw")),
            default_pod_migrator_dsn: None,
            pii_retention_keyring_path: Some(self.work_dir.join("ext_kr/retention.jcs")),
            pii_db_data_dir: Some(self.work_dir.join("pg_data")),
            pii_worm_history_path: None,
            pii_worm_signing_key_path: None,
            pii_operator: None,
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: Some(self.work_dir.join("cp_auth.key")),
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: Some(keys_json),
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: Some(self.work_dir.join("partner_assertion.key")),
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        }
    }

    pub(crate) async fn boot_server(&self) -> Result<(Arc<ApiState>, SocketAddr), String> {
        let state = Arc::new(
            ApiState::new_production_pg(
                ApiConfig::default(),
                self.pg_config(),
                CancellationToken::new(),
            )
            .await
            .map_err(|p| format!("new_production_pg failed: {} ({})", p.code, p.detail))?,
        );
        state.enable_authority_enforcement(false);
        register_test_actors(&state, &self.ten_id, &self.org_1, "")?;
        register_test_actors(&state, &self.ten_id, &self.org_2, "_2")?;
        let app = build_router(Arc::clone(&state));
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .map_err(|e| e.to_string())?;
        let addr = listener.local_addr().map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok((state, addr))
    }
}

pub(crate) fn register_test_actors(
    state: &ApiState,
    ten_id: &TenantId,
    org_id: &OrgId,
    suffix: &str,
) -> Result<(), String> {
    let admin = ActorId::parse("usr_01J00000000000000000000711").map_err(|e| e.to_string())?;
    let owner = ActorId::parse("usr_01J00000000000000000000712").map_err(|e| e.to_string())?;
    let ai = ActorId::parse("usr_01J00000000000000000000713").map_err(|e| e.to_string())?;
    let s1 = SessionId::parse("ses_01J00000000000000000000711").map_err(|e| e.to_string())?;
    let s2 = SessionId::parse("ses_01J00000000000000000000712").map_err(|e| e.to_string())?;
    let s3 = SessionId::parse("ses_01J00000000000000000000713").map_err(|e| e.to_string())?;

    for (aid, role) in [
        (&admin, "builtin.instance_admin"),
        (&owner, "builtin.chief_accountant"),
        (&ai, "builtin.chief_accountant"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{}_{role}", aid.as_str()),
                    org_id: org_id.clone(),
                    user_id: aid.as_str().to_owned(),
                    role_id: role.to_owned(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "p26_e2e".to_owned(),
                },
                SodGovernanceMode::ControlledMatrix,
            )
            .map_err(|e| e.to_string())?;
    }

    let tok_admin = format!("tok_admin{suffix}");
    let tok_owner = format!("tok_owner{suffix}");
    let tok_ai = format!("tok_ai{suffix}");
    for (tok, aid, kind, ses, role) in [
        (
            tok_admin.as_str(),
            admin.clone(),
            ActorKind::Human,
            s1.clone(),
            "builtin.instance_admin",
        ),
        (
            tok_owner.as_str(),
            owner,
            ActorKind::Human,
            s2,
            "builtin.chief_accountant",
        ),
        (
            tok_ai.as_str(),
            ai,
            ActorKind::Ai,
            s3,
            "builtin.chief_accountant",
        ),
    ] {
        state.register_bearer_session(
            tok,
            BearerSession {
                tenant_id: ten_id.clone(),
                org_id: org_id.clone(),
                actor_id: aid,
                actor_kind: kind,
                session_id: ses,
                active_role_id: role.to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
            },
        );
    }
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: admin,
        session_id: s1,
        proof_token: "proof_hum_p26".to_owned(),
        issued_at_epoch_seconds: now_utc_secs(),
        max_age_seconds: 3600,
    });
    Ok(())
}

pub(crate) fn build_signed_axlic(
    account_id: &str,
    envelope_seq: i64,
    expires_at: Option<&str>,
    paid_through_period: Option<&str>,
    active_slots: &[&str],
    max_active_orgs: u32,
    monthly_ai_credits_minor: &str,
) -> Result<Value, String> {
    let sk = SigningKey::from_bytes(&TEST_AXLIC_SEED);
    let payload = json!({
        "schema": "axioma.entitlement.envelope.v1",
        "envelopeId": format!("env_01J000000000000000000007{:02}", envelope_seq.rem_euclid(90)),
        "envelopeSeq": envelope_seq,
        "accountId": account_id,
        "issuedAt": "2026-01-01T00:00:00Z",
        "planeAInstance": {
            "contour": "smb_team",
            "instanceId": null,
            "leaseMode": if expires_at.is_some() { "annual_subscription" } else { "perpetual" },
            "expiresAt": expires_at,
            "paidThroughPeriod": paid_through_period,
            "graceDays": 14,
            "warnBeforeDays": 14,
            "monotonicClockAnchorEpochSec": 1_700_000_000i64,
            "hwBinding": null
        },
        "planeBRegcontent": {
            "channels": ["stable"],
            "updatesUntil": "2029-12-31T23:59:59Z",
            "lawWatchDeltasEnabled": true,
            "tksSubmissionProvider": "astral_oem_primary",
            "tksSubmissionOrgsQuota": 10,
            "stalePackReadWriteAllowed": true
        },
        "planeCTariffler": {
            "assignmentRevisionId": format!("trf_rev_01J000000000000000000007{:02}", envelope_seq.rem_euclid(90)),
            "tarifflerPolicyEpoch": envelope_seq.max(1),
            "fundingMode": "direct",
            "activeSlots": active_slots,
            "airgapLocalAiEd25519Pub": null,
            "quotas": {
                "maxActiveOrgs": max_active_orgs,
                "maxConcurrentSeats": 10,
                "maxStorageBytes": "10737418240",
                "monthlyAiCreditsMinor": monthly_ai_credits_minor
            }
        }
    });
    let p_bytes = canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
    let sig = B64_STANDARD.encode(sk.sign(&p_bytes).to_bytes());
    Ok(json!({
        "envelopeVersion": 1,
        "keyId": TEST_AXLIC_KEY_ID,
        "payload": payload,
        "signatureEd25519": sig
    }))
}

pub(crate) async fn http_call(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, HeaderMap, String, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let bytes = match body {
        Some(v) => canonicalize_jcs_string(&v)
            .map_err(|e| e.to_string())?
            .into_bytes(),
        None => Vec::new(),
    };
    let mut b = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    if !bytes.is_empty() {
        b = b.header("Content-Type", "application/json");
    }
    let req = b
        .body(Full::new(Bytes::from(bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let hdrs = resp.headers().clone();
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let raw = String::from_utf8_lossy(&collected).to_string();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, hdrs, raw, parsed))
}
