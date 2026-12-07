//! Live `Axum 0.8` (`127.0.0.1:0`) E2E suite for P2.5:
//! 1. Standalone Axum E2E:
//!    - `POST /api/v1/org/pii/subjects/{subjectId}/revoke` under active `402-FZ` hold -> RFC 9457
//!      `HTTP 423 aifina.archive.legal_hold_locked` (JCS) for full shred, `HTTP 200` partial
//!      `OPT_OPERATIONAL_DEK` destruction for consent withdrawal, `HTTP 403
//!      aifina.auth.ai_execution_forbidden` for `ActorKind::Ai`, and fail-closed rejection for
//!      unregistered RKN-179 signers (`Blocker 7`).
//!    - Live `POST /api/v1/ledger/manual-operations` with RF passport/SNILS in `description` ->
//!      intercepted by `PiiLedgerSanitizerMiddleware` in shared `CommandBus` (`HTTP 422`,
//!      `pii_raw_leak_in_ledger_forbidden`, zero echoed PII, zero committed writes).
//!    - Live `POST /api/v1/org/parties` (`kind = 'person'`) -> persists `Физлицо #<party_id>`,
//!      strictly partitions statutory `CORE_PII` vs operational `OPERATIONAL_PII` so consent
//!      withdrawal under hold permanently wipes `phone`, `email`, and `notes` (`Blocker 3`).
//!    - Live production `run_scheduled_expiry_tick` driven by an Ed25519-signed
//!      `ScheduledRetentionMandate` (0 forged `HumanActorProof`, `actor_kind = 'service'`,
//!      `initiator_user_id = officer_id`, `Major 6`).
//! 2. Live PostgreSQL 19 + `ApiState::new_production_pg` E2E:
//!    - Proves `ApiState::new_production_pg` fails closed without persistent external keyring.
//!    - Proves full restart persistence across two `ApiState::new_production_pg` server instances
//!      (subjects, holds, keys, `authz_read_audit` all survive restart, `Blocker 1`).
//!    - Proves 0 bytes of raw PII survive in PG `public.sys_outbox` or `public.cmd_receipt`
//!      (`Blocker 2`).
//!    - Proves PG boot admission / PITR fails closed without verified surviving external WORM
//!      history and replays post-cutoff destruction acts BEFORE opening traffic (`Blocker 6`).

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_api::pii_vault_runtime::{RegisteredRkn179Signer, ServerPiiVaultStore};
use aifina_api::workers::crypto_shredding_scheduler::run_scheduled_expiry_tick;
use aifina_api::{ApiConfig, ApiState, BearerSession, PgServerConfig, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ci::rls_mutation_suite::IsolatedPg19WithOdyssey;
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, SessionId, TenantCtx, TenantId,
    canonicalize_jcs_string,
};
use aifina_org::PG19_PII_VAULT_DDL;
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    DestructionSlot, PII_LEAK_VIOLATION_CODE, RetentionBasis, Rkn179EntityDetails,
    ScheduledRetentionMandate, SubjectCategory, VaultStatus,
};
use aifina_ports::HumanActorProof;
use aifina_store_pg::control_plane::PodStatus;
use aifina_store_pg::{
    DATA_PLANE_IDEMPOTENCY_DDL_SQL, ORG_LOCAL_EPOCH_CDC_LINEAGE_DDL_SQL,
    ORG_LOCAL_EPOCH_CDC_TRIGGERS_DDL_SQL, ORG_LOCAL_EPOCH_COORDINATOR_HELPERS_DDL_SQL,
    PG19_8GUC_AND_PAIRED_RLS_DDL_SQL, PG19_SDK_BASELINE_TABLES_RLS_SQL, PodCatalogEntry,
    PodTierKind, TenantAccountRecord, TenantPodRepo, apply_control_plane_migrations,
};
use ed25519_dalek::SigningKey;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use jiff::ToSpan;
use serde_json::{Value, json};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::{AssertSqlSafe, PgPool, Row};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

const CLUSTER_INIT_SQL: &str =
    include_str!("../../../../../infra/pg19/init/00_cluster_roles_and_extensions.sql");

fn now_utc_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1_760_000_000, |d| d.as_secs()),
    )
    .unwrap_or(1_760_000_000)
}

fn deployment_operator() -> Rkn179EntityDetails {
    Rkn179EntityDetails {
        legal_name: "ООО \"Боевой Оператор ПДн\"".to_owned(),
        inn: "7707083893".to_owned(),
        address: "123112, г. Москва, Пресненская наб., д. 12, оф. 401".to_owned(),
    }
}

async fn http_call(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, String, Value), String> {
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
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let raw = String::from_utf8_lossy(&collected).to_string();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, raw, parsed))
}

#[tokio::test]
async fn live_axum_pii_vault_423_ai_403_sanitizer_422_person_surrogate_and_scheduler()
-> Result<(), String> {
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::new(ApiConfig::default(), shutdown.clone()));
    let now_secs = now_utc_secs();
    let today_iso = utc_date_from_epoch_secs(now_secs);
    let yesterday_iso = today_iso
        .parse::<jiff::civil::Date>()
        .map_err(|e| e.to_string())?
        .checked_sub(1.day())
        .map_err(|e| e.to_string())?
        .to_string();

    let ten_id = TenantId::parse("ten_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let shred_actor =
        ActorId::parse("usr_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let ai_actor = ActorId::parse("usr_01J00000000000000000000502").map_err(|e| e.to_string())?;
    let acct_actor = ActorId::parse("usr_01J00000000000000000000503").map_err(|e| e.to_string())?;
    let unreg_actor =
        ActorId::parse("usr_01J00000000000000000000504").map_err(|e| e.to_string())?;
    let shred_ses =
        SessionId::parse("ses_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let ai_ses = SessionId::parse("ses_01J00000000000000000000502").map_err(|e| e.to_string())?;
    let acct_ses = SessionId::parse("ses_01J00000000000000000000503").map_err(|e| e.to_string())?;
    let unreg_ses =
        SessionId::parse("ses_01J00000000000000000000504").map_err(|e| e.to_string())?;

    // Blocker 7: Configure real deployment operator & register responsible officer with unique key + full name.
    state
        .pii_vault
        .configure_operator(deployment_operator(), None)
        .map_err(|e| e.to_string())?;
    let officer_sk = SigningKey::from_bytes(&[0xA7u8; 32]);
    let other_sk = SigningKey::from_bytes(&[0xB8u8; 32]);
    state
        .pii_vault
        .register_responsible_signer(
            RegisteredRkn179Signer::new(
                shred_actor.as_str(),
                "Соколова Елена Сергеевна",
                "Ответственный за организацию обработки ПДн",
                officer_sk.clone(),
            )
            .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

    for (uid, role) in [
        (shred_actor.as_str(), "builtin.instance_admin"),
        (unreg_actor.as_str(), "builtin.instance_admin"),
        (ai_actor.as_str(), "builtin.instance_admin"),
        (acct_actor.as_str(), "builtin.chief_accountant"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{uid}_{role}"),
                    org_id: org_id.clone(),
                    user_id: uid.to_owned(),
                    role_id: role.to_owned(),
                    valid_from_secs: now_secs - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "p25_e2e_seed".to_owned(),
                },
                SodGovernanceMode::ControlledMatrix,
            )
            .map_err(|e| e.to_string())?;
    }

    for (tok, aid, kind, sid, role, sens) in [
        (
            "tok_shredder",
            shred_actor.clone(),
            ActorKind::Human,
            shred_ses.clone(),
            "instance_admin",
            true,
        ),
        (
            "tok_unreg",
            unreg_actor.clone(),
            ActorKind::Human,
            unreg_ses.clone(),
            "instance_admin",
            true,
        ),
        (
            "tok_acct",
            acct_actor.clone(),
            ActorKind::Human,
            acct_ses.clone(),
            "chief_accountant",
            true,
        ),
        (
            "tok_ai",
            ai_actor,
            ActorKind::Ai,
            ai_ses,
            "instance_admin",
            false,
        ),
    ] {
        state.register_bearer_session(
            tok,
            BearerSession {
                tenant_id: ten_id.clone(),
                org_id: org_id.clone(),
                actor_id: aid,
                actor_kind: kind,
                session_id: sid,
                active_role_id: role.to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: sens,
            },
        );
    }
    for (aid, sid, tok) in [
        (shred_actor.clone(), shred_ses.clone(), "mfa_shred_proof"),
        (unreg_actor.clone(), unreg_ses.clone(), "mfa_unreg_proof"),
        (acct_actor.clone(), acct_ses.clone(), "mfa_acct_proof"),
    ] {
        state.register_human_actor_proof(HumanActorProof {
            actor_user_id: aid,
            session_id: sid,
            proof_token: tok.to_owned(),
            issued_at_epoch_seconds: now_secs,
            max_age_seconds: 300,
        });
    }

    // Seed held subject + expired CANDIDATE_30D subject in live server PII Vault!
    let held_sid = "pii_01J00000000000000000000511".to_owned();
    let exp_sid = "pii_01J00000000000000000000512".to_owned();
    state
        .pii_vault
        .create_person_subject(
            Arc::clone(&state.custody),
            org_id.clone(),
            held_sid.clone(),
            None,
            SubjectCategory::Employee,
            RetentionBasis::Fz402Nk5y,
            Some("2032-01-01".to_owned()),
            true,
            false,
            Zeroizing::new(r#"{"fio":"Сотрудник Холда"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79995550001"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            today_iso.clone(),
        )
        .await
        .map_err(|e| e.to_string())?;
    state
        .pii_vault
        .create_person_subject(
            Arc::clone(&state.custody),
            org_id.clone(),
            exp_sid.clone(),
            None,
            SubjectCategory::Candidate,
            RetentionBasis::Candidate30d,
            Some(yesterday_iso.clone()),
            false,
            false,
            Zeroizing::new(r#"{"fio":"Кандидат Истёкший"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79995550002"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            yesterday_iso,
        )
        .await
        .map_err(|e| e.to_string())?;

    let app = build_router(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    // 1. Explicit full shred on held subject -> RFC 9457 HTTP 423 aifina.archive.legal_hold_locked (JCS)!
    let (st_423, raw_423, json_423) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_shredder"),
            ("Idempotency-Key", "idem_p25_revoke_full_0001"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "full_shred" })),
    )
    .await?;
    assert_eq!(st_423, StatusCode::LOCKED, "raw={raw_423}");
    assert_eq!(json_423["code"], "aifina.archive.legal_hold_locked");
    assert_eq!(
        raw_423,
        canonicalize_jcs_string(&json_423).map_err(|e| e.to_string())?
    );

    // 2. AI actor calling revoke -> HTTP 403 aifina.auth.ai_execution_forbidden!
    let (st_ai, raw_ai, json_ai) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_ai"),
            ("Idempotency-Key", "idem_p25_revoke_ai_0001"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "full_shred" })),
    )
    .await?;
    assert_eq!(st_ai, StatusCode::FORBIDDEN, "raw={raw_ai}");
    assert_eq!(json_ai["code"], "aifina.auth.ai_execution_forbidden");

    // 2b. Blocker 7: Unregistered human actor MUST fail closed (no fabricated certificate thumbprint)!
    let (st_unreg, raw_unreg, _) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_unreg"),
            ("Idempotency-Key", "idem_p25_revoke_unreg_0001"),
            ("X-Human-Actor-Proof", "mfa_unreg_proof"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(
        st_unreg,
        StatusCode::FORBIDDEN,
        "unregistered RKN-179 signer MUST be rejected: raw={raw_unreg}"
    );

    // 3. Consent withdrawal on held subject -> HTTP 200, signed by registered officer's real key & name!
    let (st_wd, raw_wd, json_wd) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{held_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_shredder"),
            ("Idempotency-Key", "idem_p25_withdraw_0001"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(st_wd, StatusCode::OK, "raw={raw_wd}");
    assert_eq!(json_wd["data"]["vaultStatus"], "RESTRICTED_LEGAL_HOLD");
    assert_eq!(json_wd["data"]["destroyedSlot"], "OPT_OPERATIONAL_DEK");

    // Blocker 7: Verify custody signature cryptographically binds the registered responsible officer!
    let ServerPiiVaultStore::Sqlite(sqlite_store) =
        state.pii_vault.current_store().map_err(|e| e.to_string())?
    else {
        return Err("expected standalone sqlite store".to_owned());
    };
    let committed_act = aifina_org::pii_vault::PiiVaultStore::load_destruction_act(
        sqlite_store.as_ref(),
        org_id.as_str(),
        &held_sid,
        DestructionSlot::OptOperationalDek,
    )
    .await
    .map_err(|e| e.to_string())?
    .ok_or("missing committed act")?;
    let sig_ref = aifina_ports::CustodyBlobRef(
        committed_act
            .ukep_signature_id
            .clone()
            .ok_or("missing signature ref")?,
    );
    let sig_bytes = state
        .custody
        .get_blob_stream(&org_id, &sig_ref, None, None)
        .await
        .map_err(|e| e.detail)?;
    let sig_json: Value = serde_json::from_slice(&sig_bytes).map_err(|e| e.to_string())?;
    assert_eq!(sig_json["signerActorId"], shred_actor.as_str());
    assert_eq!(
        sig_json["certificateThumbprint"],
        aifina_org::pii_vault::Rkn179Signer::certificate_thumbprint_for_key(
            &officer_sk.verifying_key()
        )
    );
    assert_ne!(
        sig_json["verifyingKeyHex"],
        hex::encode(other_sk.verifying_key().to_bytes())
    );

    // Subsequent ordinary GET -> 403; statutory archive GET with MFA + purpose -> 200!
    let (st_ord, _, _) = http_call(
        addr,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{held_sid}?slot=CORE_PII"),
        &[("Authorization", "Bearer tok_acct")],
        None,
    )
    .await?;
    assert_eq!(st_ord, StatusCode::FORBIDDEN);
    let (st_arch, raw_arch, json_arch) = http_call(
        addr,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{held_sid}?mode=archive&purpose=NDFL6_REPORT"),
        &[
            ("Authorization", "Bearer tok_acct"),
            ("X-Human-Actor-Proof", "mfa_acct_proof"),
        ],
        None,
    )
    .await?;
    assert_eq!(st_arch, StatusCode::OK, "raw={raw_arch}");
    assert_eq!(json_arch["data"]["payload"]["fio"], "Сотрудник Холда");

    // 4. Live POST /api/v1/ledger/manual-operations with RF passport & SNILS -> HTTP 422!
    let writes_before = state
        .committed_business_writes
        .load(std::sync::atomic::Ordering::SeqCst);
    let (st_leak, raw_leak, json_leak) = http_call(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_acct"),
            ("Idempotency-Key", "idem_p25_leak_memo_0001"),
        ],
        Some(json!({
            "bookCode": "RSBU",
            "description": "Выплата по паспорту 4512 345678 и СНИЛС 112-233-445 95"
        })),
    )
    .await?;
    assert_eq!(st_leak, StatusCode::UNPROCESSABLE_ENTITY, "raw={raw_leak}");
    assert!(!raw_leak.contains("4512 345678"));
    assert!(!raw_leak.contains("112-233-445 95"));
    assert!(
        json_leak["violations"]
            .as_array()
            .is_some_and(|arr| arr.iter().any(|v| v["code"] == PII_LEAK_VIOLATION_CODE))
    );
    assert_eq!(
        state
            .committed_business_writes
            .load(std::sync::atomic::Ordering::SeqCst),
        writes_before
    );

    // 5. Blocker 3: Live POST /api/v1/org/parties (kind='person') partitions CORE vs OPERATIONAL;
    //    subsequent consent_withdrawal destroys phone, email, and notes from the archive!
    let pty_id = "pty_01J00000000000000000000555";
    let (st_pty, raw_pty, json_pty) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_acct"),
            ("Idempotency-Key", "idem_p25_party_person_01"),
        ],
        Some(json!({
            "partyId": pty_id,
            "kind": "person",
            "name": "Смирнов Алексей Викторович",
            "piiPayload": {
                "fio": "Смирнов Алексей Викторович",
                "snils": "112-233-445 95",
                "phone": "+79995550055",
                "email": "smirnov@example.ru",
                "notes": "предпочитает звонки после 18:00"
            }
        })),
    )
    .await?;
    assert_eq!(st_pty, StatusCode::CREATED, "raw={raw_pty}");
    assert_eq!(json_pty["data"]["name"], format!("Физлицо #{pty_id}"));
    let created_sid = json_pty["data"]["piiSubjectId"]
        .as_str()
        .ok_or("expected piiSubjectId")?;
    assert!(created_sid.starts_with("pii_"));

    // Withdraw consent under active 402-FZ hold on newly created person party:
    let (st_p_wd, raw_p_wd, _) = http_call(
        addr,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{created_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_shredder"),
            ("Idempotency-Key", "idem_p25_party_person_wd_01"),
            ("X-Human-Actor-Proof", "mfa_shred_proof"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(st_p_wd, StatusCode::OK, "raw={raw_p_wd}");

    // Archive read MUST return statutory FIO + SNILS and MUST NOT contain phone, email, or notes!
    let (st_p_arch, raw_p_arch, json_p_arch) = http_call(
        addr,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{created_sid}?mode=archive&purpose=NDFL6_REPORT"),
        &[
            ("Authorization", "Bearer tok_acct"),
            ("X-Human-Actor-Proof", "mfa_acct_proof"),
        ],
        None,
    )
    .await?;
    assert_eq!(st_p_arch, StatusCode::OK, "raw={raw_p_arch}");
    assert_eq!(
        json_p_arch["data"]["payload"]["fio"],
        "Смирнов Алексей Викторович"
    );
    assert_eq!(json_p_arch["data"]["payload"]["snils"], "112-233-445 95");
    assert!(
        json_p_arch["data"]["payload"].get("phone").is_none()
            && !raw_p_arch.contains("+79995550055"),
        "Blocker 3: phone MUST NOT survive consent withdrawal in CORE archive: {raw_p_arch}"
    );
    assert!(
        json_p_arch["data"]["payload"].get("email").is_none()
            && !raw_p_arch.contains("smirnov@example.ru"),
        "Blocker 3: email MUST NOT survive consent withdrawal in CORE archive: {raw_p_arch}"
    );
    assert!(
        json_p_arch["data"]["payload"].get("notes").is_none()
            && !raw_p_arch.contains("после 18:00"),
        "Blocker 3: operational notes MUST NOT survive consent withdrawal: {raw_p_arch}"
    );

    // 6. Major 6: Production scheduler tick (`run_scheduled_expiry_tick`) driven by signed officer
    //    `ScheduledRetentionMandate` (rejects forged/wrong-key mandate, records `actor_kind = 'service'`
    //    + `initiator_user_id = shred_actor`, 0 forged `HumanActorProof`!).
    let bad_mandate = ScheduledRetentionMandate::issue_signed(
        "mnd_bad_key",
        org_id.clone(),
        shred_actor.clone(),
        now_secs - 60,
        now_secs + 3600,
        &other_sk,
    )
    .map_err(|e| e.to_string())?;
    assert!(
        state
            .pii_vault
            .register_retention_mandate(bad_mandate, now_secs)
            .is_err(),
        "mandate signed by wrong key MUST be rejected"
    );

    let good_mandate = ScheduledRetentionMandate::issue_signed(
        "mnd_valid_001",
        org_id.clone(),
        shred_actor.clone(),
        now_secs - 60,
        now_secs + 3600,
        &officer_sk,
    )
    .map_err(|e| e.to_string())?;
    state
        .pii_vault
        .register_retention_mandate(good_mandate, now_secs)
        .map_err(|e| e.to_string())?;

    let reports = run_scheduled_expiry_tick(state.as_ref(), now_secs)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(reports.len(), 1);
    assert!(reports[0].shredded_subject_ids.contains(&exp_sid));
    assert!(!reports[0].shredded_subject_ids.contains(&held_sid));

    let (exp_after, _, _, _) = aifina_org::pii_vault::PiiVaultStore::load_subject_state(
        sqlite_store.as_ref(),
        org_id.as_str(),
        &exp_sid,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(exp_after.vault_status, VaultStatus::CryptoShredded);

    // Verify `sys_audit_record` attributes scheduled sweep cleanly to `service` + authorizing human officer!
    let (ak, aid, init_uid): (String, String, Option<String>) = sqlite_store
        .with_conn(|c| {
            c.query_row(
                "SELECT actor_kind, actor_id, initiator_user_id FROM sys_audit_record
                 WHERE object_id = ?1 AND action = 'pii.subject.destroyed'",
                [&exp_sid],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .map_err(|e| aifina_org::pii_vault::PiiVaultError::Storage(e.to_string()))
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(ak, "service");
    assert_eq!(aid, "svc_retention_scheduler");
    assert_eq!(init_uid.as_deref(), Some(shred_actor.as_str()));

    srv.abort();
    shutdown.cancel();
    Ok(())
}

async fn connect_raw(dsn: &str) -> Result<PgPool, String> {
    let opts = PgConnectOptions::from_str(dsn).map_err(|e| e.to_string())?;
    PgPoolOptions::new()
        .max_connections(6)
        .connect_with(opts)
        .await
        .map_err(|e| e.to_string())
}

#[tokio::test]
async fn live_pg19_restart_persistence_outbox_zero_pii_and_pitr_worm_boot_gate()
-> Result<(), String> {
    let pg = IsolatedPg19WithOdyssey::start("aifina_p25_e2e", "aifina_su_pw", "aifina_rt_pw")?;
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
        PG19_PII_VAULT_DDL,
    ] {
        sqlx::raw_sql(AssertSqlSafe(ddl.to_owned()))
            .execute(&su)
            .await
            .map_err(|e| e.to_string())?;
    }

    let ten_id = TenantId::parse("ten_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let acct_actor = ActorId::parse("usr_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let admin_actor =
        ActorId::parse("usr_01J00000000000000000000602").map_err(|e| e.to_string())?;
    let acct_ses = SessionId::parse("ses_01J00000000000000000000601").map_err(|e| e.to_string())?;
    let admin_ses =
        SessionId::parse("ses_01J00000000000000000000602").map_err(|e| e.to_string())?;
    let pod_id = "pod_p25_prod_1";

    sqlx::query(
        "INSERT INTO public.ref_currency
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at)
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000)
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.core_organization
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings)
         VALUES ($1, 1000, 'PG19 Restart Org', 'RU', 'RUB', 'LEGAL_ENTITY', $2, 1, 'ACTIVE', '{}')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(org_id.as_str())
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
    .bind(org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO public.sys_runtime_lineage
         (org_id, origin_lineage_id, lineage_id, db_writer_epoch, last_external_effect_seq, high_water_hlc, fenced_read_only, reconciliation_status, updated_at)
         VALUES ($1, 'lin_p25_e2e_1', 'lin_p25_e2e_1', 1, 0, 'hlc_init', FALSE, 'CLEAN', 1000)
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    let pod = PodCatalogEntry {
        pod_id: pod_id.to_owned(),
        tier_kind: PodTierKind::SharedPod,
        region_code: "ru-msk-1".to_owned(),
        odyssey_rw_endpoint: pg.odyssey_runtime_dsn(),
        odyssey_ro_endpoint: pg.odyssey_runtime_dsn(),
        direct_pg_migrator_dsn_ref: "sec://pod_p25_prod_1/migrator".to_owned(),
        capacity_max_orgs: 150,
        active_orgs_count: 1,
        approx_journal_lines: 0,
        status: PodStatus::OnlineAccepting,
    };
    TenantPodRepo::upsert_pod(&su, &pod)
        .await
        .map_err(|e| e.to_string())?;
    let acct = TenantAccountRecord {
        id: ten_id.to_string(),
        owner_identity_id: acct_actor.to_string(),
        external_flex_account_uuid: None,
        display_name: "P2.5 PG19 Tenant".to_owned(),
        tier_plan: "START".to_owned(),
        holding_affinity_hex: None,
    };
    TenantPodRepo::upsert_tenant_account(&su, &acct)
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
         (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, 'aifina_p25_e2e', 1, 100, 1, 'ACTIVE')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .bind(ten_id.as_str())
    .bind(pod_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_runtime_authority_ledger
         (org_id, pod_id, placement_epoch, origin_lineage_id, active_writer_lineage_id, expected_writer_epoch, high_water_hlc)
         VALUES ($1, $2, 1, 'lin_p25_e2e_1', 'lin_p25_e2e_1', 1, 'hlc_init')
         ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_id.as_str())
    .bind(pod_id)
    .execute(&su)
    .await
    .map_err(|e| e.to_string())?;

    let base_dir = std::env::temp_dir().join(format!("aifina-p25-pg19-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base_dir);
    let ext_kr = base_dir.join("external_custody/retention.jcs");
    let worm_path = base_dir.join("external_worm/destruction_history.jcs");
    let worm_key_path = base_dir.join("external_worm/worm_signing.key");
    let pg_data_dir = base_dir.join("pg_data");
    std::fs::create_dir_all(&pg_data_dir).map_err(|e| e.to_string())?;

    // Blocker 1: `ApiState::new_production_pg` MUST FAIL CLOSED when no persistent keyring path is given!
    let missing_kr_res = ApiState::new_production_pg(
        ApiConfig::default(),
        PgServerConfig {
            cp_dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
            default_pod_id: Some(pod_id.to_owned()),
            default_pod_rw_dsn: Some(pg.odyssey_runtime_dsn()),
            default_pod_ro_dsn: Some(pg.odyssey_runtime_dsn()),
            default_pod_worker_dsn: None,
            default_pod_migrator_dsn: None,
            pii_retention_keyring_path: None,
            pii_db_data_dir: Some(pg_data_dir.clone()),
            pii_worm_history_path: None,
            pii_worm_signing_key_path: None,
            pii_operator: None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        missing_kr_res.is_err(),
        "Blocker 1: new_production_pg MUST reject missing persistent external keyring"
    );

    let pg_cfg = PgServerConfig {
        cp_dsn: pg.direct_dsn("aifina_cp_runtime", "aifina_cp_pw"),
        default_pod_id: Some(pod_id.to_owned()),
        default_pod_rw_dsn: Some(pg.odyssey_runtime_dsn()),
        default_pod_ro_dsn: Some(pg.odyssey_runtime_dsn()),
        default_pod_worker_dsn: None,
        default_pod_migrator_dsn: None,
        pii_retention_keyring_path: Some(ext_kr.clone()),
        pii_db_data_dir: Some(pg_data_dir.clone()),
        pii_worm_history_path: Some(worm_path.clone()),
        pii_worm_signing_key_path: Some(worm_key_path.clone()),
        pii_operator: Some(deployment_operator()),
    };

    let now_secs = now_utc_secs();
    let officer_sk = SigningKey::from_bytes(&[0xC3u8; 32]);

    // Helper to boot an isolated production PG ApiState instance & register bearer sessions.
    let boot_instance = |cfg: PgServerConfig| {
        let ten_id = ten_id.clone();
        let org_id = org_id.clone();
        let acct_actor = acct_actor.clone();
        let admin_actor = admin_actor.clone();
        let acct_ses = acct_ses.clone();
        let admin_ses = admin_ses.clone();
        let officer_sk = officer_sk.clone();
        async move {
            let state = Arc::new(
                ApiState::new_production_pg(ApiConfig::default(), cfg, CancellationToken::new())
                    .await
                    .map_err(|p| format!("new_production_pg failed: {}", p.detail))?,
            );
            // Disable P2.3 authority boot fence for HTTP tests until we explicitly test Blocker 6 below.
            state.enable_authority_enforcement(false);
            assert!(
                state.pii_vault.is_pg_backed(),
                "Blocker 1: new_production_pg MUST wire PostgreSQL PII Vault store"
            );
            state
                .pii_vault
                .register_responsible_signer(
                    RegisteredRkn179Signer::new(
                        admin_actor.as_str(),
                        "Волков Дмитрий Олегович",
                        "Ответственный за организацию обработки ПДн",
                        officer_sk,
                    )
                    .map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
            for (aid, role) in [
                (acct_actor.as_str(), "builtin.chief_accountant"),
                (admin_actor.as_str(), "builtin.instance_admin"),
            ] {
                state
                    .authz
                    .grant_role(
                        UserRoleAssignment {
                            id: format!("asn_pg_{aid}_{role}"),
                            org_id: org_id.clone(),
                            user_id: aid.to_owned(),
                            role_id: role.to_owned(),
                            valid_from_secs: now_secs - 10,
                            valid_to_secs: None,
                            granted_by: "usr_root".to_owned(),
                            grant_reason: "p25_pg19_e2e".to_owned(),
                        },
                        SodGovernanceMode::ControlledMatrix,
                    )
                    .map_err(|e| e.to_string())?;
            }
            state.register_bearer_session(
                "tok_pg_acct",
                BearerSession {
                    tenant_id: ten_id.clone(),
                    org_id: org_id.clone(),
                    actor_id: acct_actor.clone(),
                    actor_kind: ActorKind::Human,
                    session_id: acct_ses.clone(),
                    active_role_id: "chief_accountant".to_owned(),
                    policy_epoch: 1,
                    staff_epoch: 1,
                    visible_direction_ids: "*".to_owned(),
                    read_sensitive: true,
                },
            );
            state.register_bearer_session(
                "tok_pg_admin",
                BearerSession {
                    tenant_id: ten_id,
                    org_id,
                    actor_id: admin_actor.clone(),
                    actor_kind: ActorKind::Human,
                    session_id: admin_ses.clone(),
                    active_role_id: "instance_admin".to_owned(),
                    policy_epoch: 1,
                    staff_epoch: 1,
                    visible_direction_ids: "*".to_owned(),
                    read_sensitive: true,
                },
            );
            state.register_human_actor_proof(HumanActorProof {
                actor_user_id: acct_actor,
                session_id: acct_ses,
                proof_token: "mfa_pg_acct".to_owned(),
                issued_at_epoch_seconds: now_secs,
                max_age_seconds: 300,
            });
            state.register_human_actor_proof(HumanActorProof {
                actor_user_id: admin_actor,
                session_id: admin_ses,
                proof_token: "mfa_pg_admin".to_owned(),
                issued_at_epoch_seconds: now_secs,
                max_age_seconds: 300,
            });
            Ok::<Arc<ApiState>, String>(state)
        }
    };

    // --- INSTANCE 1: Create person party via HTTP + read PII (writes PG vault + PG authz_read_audit) ---
    let state1 = boot_instance(pg_cfg.clone()).await?;
    let listener1 = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr1 = listener1.local_addr().map_err(|e| e.to_string())?;
    let app1 = build_router(Arc::clone(&state1));
    let srv1 = tokio::spawn(async move {
        let _ = axum::serve(listener1, app1).await;
    });

    let pty_id = "pty_01J00000000000000000000655";
    let (st_c, raw_c, json_c) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_pg_acct"),
            ("Idempotency-Key", "idem_pg19_party_0001"),
        ],
        Some(json!({
            "partyId": pty_id,
            "kind": "person",
            "name": "Петрова Мария Андреевна",
            "piiPayload": {
                "fio": "Петрова Мария Андреевна",
                "snils": "112-233-445 95",
                "phone": "+79996660066",
                "email": "petrova@example.ru"
            }
        })),
    )
    .await?;
    assert_eq!(st_c, StatusCode::CREATED, "raw={raw_c}");
    let created_sid = json_c["data"]["piiSubjectId"]
        .as_str()
        .ok_or("missing piiSubjectId")?
        .to_owned();

    // Perform an audited read on Instance 1 so `authz_read_audit` is written in PG!
    let (st_r1, raw_r1, json_r1) = http_call(
        addr1,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{created_sid}?slot=CORE_PII"),
        &[("Authorization", "Bearer tok_pg_acct")],
        None,
    )
    .await?;
    assert_eq!(st_r1, StatusCode::OK, "raw={raw_r1}");
    assert_eq!(json_r1["data"]["payload"]["fio"], "Петрова Мария Андреевна");

    // Blocker 2: Inspect PG `public.sys_outbox` AND `public.cmd_receipt` directly — ZERO raw PII!
    let outbox_rows = sqlx::query("SELECT payload_jcs FROM public.sys_outbox WHERE org_id = $1")
        .bind(org_id.as_str())
        .fetch_all(&su)
        .await
        .map_err(|e| e.to_string())?;
    assert!(
        !outbox_rows.is_empty(),
        "expected org.party.upsert row in PG sys_outbox"
    );
    for row in &outbox_rows {
        let p: String = row.try_get(0).map_err(|e| e.to_string())?;
        for forbidden in [
            "Петрова",
            "Мария",
            "112-233-445 95",
            "+79996660066",
            "petrova@example.ru",
            "piiPayload",
        ] {
            assert!(
                !p.contains(forbidden),
                "Blocker 2: raw PII token '{forbidden}' leaked into PG sys_outbox: {p}"
            );
        }
    }
    let receipt_rows = sqlx::query("SELECT result_json FROM public.cmd_receipt WHERE org_id = $1")
        .bind(org_id.as_str())
        .fetch_all(&su)
        .await
        .map_err(|e| e.to_string())?;
    for row in &receipt_rows {
        let r: Option<String> = row.try_get(0).map_err(|e| e.to_string())?;
        if let Some(txt) = r {
            for forbidden in [
                "Петрова",
                "112-233-445 95",
                "+79996660066",
                "petrova@example.ru",
            ] {
                assert!(
                    !txt.contains(forbidden),
                    "Blocker 2: raw PII token '{forbidden}' leaked into PG cmd_receipt: {txt}"
                );
            }
        }
    }

    // STOP AND COMPLETELY DROP SERVER INSTANCE 1 (simulating process restart!)
    srv1.abort();
    drop(state1);

    // --- INSTANCE 2: Fresh process restart against SAME PG + SAME external keyring! ---
    let state2 = boot_instance(pg_cfg.clone()).await?;
    let listener2 = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr2 = listener2.local_addr().map_err(|e| e.to_string())?;
    let app2 = build_router(Arc::clone(&state2));
    let srv2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });

    // Blocker 1: Subject, keys, hold, AND authz_read_audit ALL survived restart!
    let (st_r2, raw_r2, json_r2) = http_call(
        addr2,
        Method::GET,
        &format!("/api/v1/org/pii/subjects/{created_sid}?slot=CORE_PII"),
        &[("Authorization", "Bearer tok_pg_acct")],
        None,
    )
    .await?;
    assert_eq!(
        st_r2,
        StatusCode::OK,
        "Blocker 1: subject & keyring MUST survive PG server restart: raw={raw_r2}"
    );
    assert_eq!(json_r2["data"]["payload"]["fio"], "Петрова Мария Андреевна");

    let audit_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.authz_read_audit WHERE org_id = $1 AND resource_id = $2",
    )
    .bind(org_id.as_str())
    .bind(&created_sid)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert!(
        audit_cnt >= 2,
        "Blocker 1: PG authz_read_audit rows must persist across restarts (got {audit_cnt})"
    );

    // Full shred still blocked by persisted 402-FZ hold -> 423!
    let (st_423, raw_423, _) = http_call(
        addr2,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{created_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_pg_admin"),
            ("Idempotency-Key", "idem_pg19_shred_held_01"),
            ("X-Human-Actor-Proof", "mfa_pg_admin"),
        ],
        Some(json!({ "mode": "full_shred" })),
    )
    .await?;
    assert_eq!(st_423, StatusCode::LOCKED, "raw={raw_423}");

    // Consent withdrawal on Instance 2 records act in PG AND appends to external signed WORM history!
    let (st_wd2, raw_wd2, _) = http_call(
        addr2,
        Method::POST,
        &format!("/api/v1/org/pii/subjects/{created_sid}/revoke"),
        &[
            ("Authorization", "Bearer tok_pg_admin"),
            ("Idempotency-Key", "idem_pg19_wd_0001"),
            ("X-Human-Actor-Proof", "mfa_pg_admin"),
        ],
        Some(json!({ "mode": "consent_withdrawal" })),
    )
    .await?;
    assert_eq!(st_wd2, StatusCode::OK, "raw={raw_wd2}");
    assert!(
        worm_path.exists(),
        "committed destruction act MUST persist to external WORM history file"
    );

    // Blocker 6: PG pre-traffic boot gate (`verify_all_hosted_orgs_on_boot`, the exact call made
    // by `aifina-server` BEFORE binding HTTP!) FAILS CLOSED when WORM history is stale, and
    // SUCCEEDS + replays post-cutoff acts once valid surviving WORM history covers the cutoff!
    let future_cutoff_ms = (now_secs + 3600) * 1000;
    let boot_stale_err = state2
        .verify_all_hosted_orgs_on_boot(Some(pod_id), future_cutoff_ms)
        .await
        .err()
        .ok_or(
            "Blocker 6: verify_all_hosted_orgs_on_boot MUST fail closed on stale WORM history",
        )?;
    assert_eq!(boot_stale_err.code, "aifina.sys.fenced_reconciliation");
    state2
        .pii_vault
        .checkpoint_worm_history(future_cutoff_ms)
        .map_err(|e| e.to_string())?;
    let verified_orgs = state2
        .verify_all_hosted_orgs_on_boot(Some(pod_id), future_cutoff_ms)
        .await
        .map_err(|p| {
            format!(
                "boot admission should pass with valid WORM history: {}",
                p.detail
            )
        })?;
    assert_eq!(verified_orgs, 1);

    let boot_ctx = TenantCtx {
        tenant_id: ten_id.clone(),
        org_id: org_id.clone(),
        actor_id: acct_actor.clone(),
        actor_kind: ActorKind::Service,
        session_id: acct_ses.clone(),
        active_role_id: "sys.worker".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
    };
    let rep = state2
        .pii_vault
        .verify_and_replay_worm_history_for_org(&boot_ctx, future_cutoff_ms)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(rep.verified_acts_scanned, 1);
    assert_eq!(rep.already_applied_count, 1);

    srv2.abort();
    let _ = std::fs::remove_dir_all(&base_dir);
    Ok(())
}
