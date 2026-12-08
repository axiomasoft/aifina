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

use aifina_api::pii_vault_runtime::{
    RegisteredRkn179Signer, Rkn179SignerConfigEntry, ServerPiiVaultStore,
};
use aifina_api::workers::crypto_shredding_scheduler::run_scheduled_expiry_tick;
use aifina_api::{ApiConfig, ApiState, BearerSession, PgServerConfig, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_ci::pg19_odyssey::IsolatedPg19WithOdyssey;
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
    apply_data_plane_p26_licensing_migrations,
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

    // 5a. Blocker 3: Explicit `"core"` sub-object with operational contact (`mobilePhone`) MUST be rejected!
    let (st_bad_core, raw_bad_core, json_bad_core) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_acct"),
            ("Idempotency-Key", "idem_p25_party_bad_core_01"),
        ],
        Some(json!({
            "partyId": "pty_01J00000000000000000000554",
            "kind": "person",
            "name": "Нарушитель Слота",
            "piiPayload": {
                "core": {
                    "fio": "Нарушитель Слота",
                    "mobilePhone": "+79998887766"
                }
            }
        })),
    )
    .await?;
    assert_eq!(
        st_bad_core,
        StatusCode::BAD_REQUEST,
        "Blocker 3: explicit core.mobilePhone MUST be rejected with 400 invalid_payload: raw={raw_bad_core}"
    );
    assert_eq!(json_bad_core["code"], "aifina.validation.invalid_payload");

    // 5. Blocker 3: Live POST /api/v1/org/parties (kind='person') partitions CORE vs OPERATIONAL;
    //    subsequent consent_withdrawal destroys phone, mobilePhone, email, and notes from the archive!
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
                "mobilePhone": "+79995550099",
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

    // Archive read MUST return statutory FIO + SNILS and MUST NOT contain phone, mobilePhone, email, or notes!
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
            && json_p_arch["data"]["payload"].get("mobilePhone").is_none()
            && !raw_p_arch.contains("+79995550055")
            && !raw_p_arch.contains("+79995550099"),
        "Blocker 3: phone/mobilePhone MUST NOT survive consent withdrawal in CORE archive: {raw_p_arch}"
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
    apply_data_plane_p26_licensing_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;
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
    apply_data_plane_p26_licensing_migrations(&su)
        .await
        .map_err(|e| e.to_string())?;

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
    let signers_dir = base_dir.join("external_signers");
    let officer_key_path = signers_dir.join("officer_volkov.key");
    let signers_cfg_path = signers_dir.join("rkn179_signers.json");
    let mandates_path = base_dir.join("external_mandates/retention_mandates.jcs");
    let pg_data_dir = base_dir.join("pg_data");
    std::fs::create_dir_all(&pg_data_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&signers_dir).map_err(|e| e.to_string())?;

    // Blocker 7: Write real production officer Ed25519 key & RKN-179 signers config JSON on disk
    // so production `ApiState::new_production_pg` loads responsible signers WITHOUT test hooks!
    let officer_sk = SigningKey::from_bytes(&[0xC3u8; 32]);
    std::fs::write(&officer_key_path, hex::encode(officer_sk.to_bytes()))
        .map_err(|e| e.to_string())?;
    let signers_cfg = vec![Rkn179SignerConfigEntry {
        actor_id: admin_actor.to_string(),
        full_name: "Волков Дмитрий Олегович".to_owned(),
        position: "Ответственный за организацию обработки ПДн".to_owned(),
        signing_key_path: officer_key_path.clone(),
    }];
    std::fs::write(
        &signers_cfg_path,
        canonicalize_jcs_string(&signers_cfg).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;

    let cp_auth_key_path = base_dir.join("cp_authority.key");
    std::fs::write(&cp_auth_key_path, "01".repeat(32)).map_err(|e| e.to_string())?;
    let partner_assertion_key_path = base_dir.join("partner_assertion.key");
    std::fs::write(&partner_assertion_key_path, "02".repeat(32)).map_err(|e| e.to_string())?;
    let lic_seed = *b"axioma-lic-ed25519-2026-q4-test1";
    let lic_sk = ed25519_dalek::SigningKey::from_bytes(&lic_seed);
    use base64::Engine as _;
    let lic_pub_b64 =
        base64::engine::general_purpose::STANDARD.encode(lic_sk.verifying_key().to_bytes());
    let axlic_keys_json = serde_json::json!({
        "keys": {
            "axioma-lic-ed25519-2026-q4": lic_pub_b64
        }
    })
    .to_string();

    // Blocker 1: `ApiState::new_production_pg` MUST FAIL CLOSED when no persistent keyring path is given!
    let missing_kr_res = ApiState::new_production_pg(
        ApiConfig::default(),
        PgServerConfig {
            payroll_egress_config_path: None,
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
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: Some(cp_auth_key_path.clone()),
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: Some(axlic_keys_json.clone()),
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: Some(partner_assertion_key_path.clone()),
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        missing_kr_res.is_err(),
        "Blocker 1: new_production_pg MUST reject missing persistent external keyring"
    );

    // Blocker 7: `ApiState::new_production_pg` MUST FAIL CLOSED when operator is set without signers config!
    let missing_signers_res = ApiState::new_production_pg(
        ApiConfig::default(),
        PgServerConfig {
            payroll_egress_config_path: None,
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
            pii_signers_config_path: None,
            pii_retention_mandates_path: None,
            cp_authority_signing_key_path: Some(cp_auth_key_path.clone()),
            cp_authority_key_id: None,
            axlic_verifying_keys_path: None,
            axlic_verifying_keys_json: Some(axlic_keys_json.clone()),
            axlic_schema_path: None,
            local_instance_id: None,
            local_hw_traits: None,
            axlic_issuer_signing_key_path: None,
            axlic_issuer_key_id: None,
            tariffler_verifying_keys_path: None,
            partner_assertion_signing_key_path: Some(partner_assertion_key_path.clone()),
            partner_assertion_key_id: None,
            partner_assertion_verifying_keys_path: None,
            partner_assertion_verifying_keys_json: None,
        },
        CancellationToken::new(),
    )
    .await;
    assert!(
        missing_signers_res.is_err(),
        "Blocker 7: new_production_pg MUST reject operator configured without responsible signers config"
    );

    let pg_cfg = PgServerConfig {
        payroll_egress_config_path: None,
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
        pii_signers_config_path: Some(signers_cfg_path.clone()),
        pii_retention_mandates_path: Some(mandates_path.clone()),
        cp_authority_signing_key_path: Some(cp_auth_key_path),
        cp_authority_key_id: None,
        axlic_verifying_keys_path: None,
        axlic_verifying_keys_json: Some(axlic_keys_json),
        axlic_schema_path: None,
        local_instance_id: None,
        local_hw_traits: None,
        axlic_issuer_signing_key_path: None,
        axlic_issuer_key_id: None,
        tariffler_verifying_keys_path: None,
        partner_assertion_signing_key_path: Some(partner_assertion_key_path),
        partner_assertion_key_id: None,
        partner_assertion_verifying_keys_path: None,
        partner_assertion_verifying_keys_json: None,
    };

    let now_secs = now_utc_secs();
    let today_iso = utc_date_from_epoch_secs(now_secs);
    let yesterday_iso = today_iso
        .parse::<jiff::civil::Date>()
        .map_err(|e| e.to_string())?
        .checked_sub(1.day())
        .map_err(|e| e.to_string())?
        .to_string();

    // Helper to boot an isolated production PG ApiState instance & register bearer sessions.
    // ZERO test-only `register_responsible_signer` or `register_retention_mandate` calls!
    let boot_instance = |cfg: PgServerConfig| {
        let ten_id = ten_id.clone();
        let org_id = org_id.clone();
        let acct_actor = acct_actor.clone();
        let admin_actor = admin_actor.clone();
        let acct_ses = acct_ses.clone();
        let admin_ses = admin_ses.clone();
        async move {
            let state = Arc::new(
                ApiState::new_production_pg(ApiConfig::default(), cfg, CancellationToken::new())
                    .await
                    .map_err(|p| format!("new_production_pg failed: {}", p.detail))?,
            );
            // Disable P2.3 authority boot fence for HTTP tests until we explicitly test Blocker 6 below.
            state.enable_authority_enforcement(false);
            if let Some(ref es) = state.entitlement_store {
                use base64::Engine as _;
                use ed25519_dalek::Signer as _;
                let sk = ed25519_dalek::SigningKey::from_bytes(&lic_seed);
                let payload = serde_json::json!({
                    "schema": "axioma.entitlement.envelope.v1",
                    "envelopeId": "env_01J00000000000000000000099",
                    "envelopeSeq": 1,
                    "accountId": ten_id.as_str(),
                    "issuedAt": "2026-01-01T00:00:00Z",
                    "planeAInstance": {
                        "contour": "smb_team", "instanceId": null, "leaseMode": "perpetual",
                        "expiresAt": null, "paidThroughPeriod": "2029-12", "graceDays": 14,
                        "warnBeforeDays": 14, "monotonicClockAnchorEpochSec": 1_700_000_000i64, "hwBinding": null
                    },
                    "planeBRegcontent": {
                        "channels": ["stable"], "updatesUntil": "2029-12-31T23:59:59Z",
                        "lawWatchDeltasEnabled": true, "tksSubmissionProvider": "astral_oem_primary",
                        "tksSubmissionOrgsQuota": 10, "stalePackReadWriteAllowed": true
                    },
                    "planeCTariffler": {
                        "assignmentRevisionId": "trf_rev_01J00000000000000000000099",
                        "tarifflerPolicyEpoch": 1, "fundingMode": "direct",
                        "activeSlots": ["app:accounting", "addon:ai_autopilot"],
                        "airgapLocalAiEd25519Pub": null,
                        "quotas": { "maxActiveOrgs": 10, "maxConcurrentSeats": 10, "maxStorageBytes": "10737418240", "monthlyAiCreditsMinor": "500000" }
                    }
                });
                let p_bytes =
                    aifina_core::canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
                let sig =
                    base64::engine::general_purpose::STANDARD.encode(sk.sign(&p_bytes).to_bytes());
                let raw_axlic = serde_json::json!({
                    "envelopeVersion": 1,
                    "keyId": "axioma-lic-ed25519-2026-q4",
                    "payload": payload,
                    "signatureEd25519": sig
                })
                .to_string();
                let boot_ctx = aifina_core::TenantCtx {
                    tenant_id: ten_id.clone(),
                    org_id: org_id.clone(),
                    actor_id: admin_actor.clone(),
                    actor_kind: ActorKind::Human,
                    session_id: admin_ses.clone(),
                    active_role_id: "builtin.instance_admin".to_owned(),
                    policy_epoch: 1,
                    staff_epoch: 1,
                    correlation_id: aifina_core::CommandReceiptId::generate(),
                    visible_direction_ids: "*".to_owned(),
                    read_sensitive: false,
                };
                es.activate_axlic_for_ctx(&boot_ctx, &raw_axlic, now_secs)
                    .await
                    .map_err(|e| format!("activate_axlic_for_ctx failed: {}", e.detail))?;
            }
            assert!(
                state.pii_vault.is_pg_backed(),
                "Blocker 1: new_production_pg MUST wire PostgreSQL PII Vault store"
            );
            assert_eq!(
                state.pii_vault.registered_signer_count(),
                1,
                "Blocker 7: new_production_pg MUST load responsible signers from production config"
            );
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

    // --- INSTANCE 1: Create person party via HTTP + test B2 atomic rollback + register persistent mandate ---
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

    // Blocker 2 regression test: duplicate SNILS blind index fails INSIDE PG TX2 after `party_party`
    // and `pii_vault_subject` inserts! PG MUST roll back the entire TX2 so ZERO `201 Created` receipt,
    // ZERO orphan party, and ZERO orphan subject are committed — and retrying the SAME Idempotency-Key
    // MUST NOT replay `201 Created`!
    let pty_dup_id = "pty_01J00000000000000000000656";
    let dup_body = json!({
        "partyId": pty_dup_id,
        "kind": "person",
        "name": "Дубль СНИЛС Ошибка",
        "piiPayload": {
            "fio": "Дубль СНИЛС Ошибка",
            "snils": "112-233-445 95",
            "phone": "+79996660099",
            "email": "dup@example.ru"
        }
    });
    let (st_dup1, raw_dup1, _) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_pg_acct"),
            ("Idempotency-Key", "idem_pg19_party_dup_fail"),
        ],
        Some(dup_body.clone()),
    )
    .await?;
    assert_ne!(
        st_dup1,
        StatusCode::CREATED,
        "Blocker 2 regression: failed subject creation MUST NOT return 201 Created: raw={raw_dup1}"
    );
    let dup_party_cnt: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM public.party_party WHERE org_id = $1 AND id = $2")
            .bind(org_id.as_str())
            .bind(pty_dup_id)
            .fetch_one(&su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        dup_party_cnt, 0,
        "Blocker 2 regression: failed TX2 MUST roll back party_party insert"
    );
    let dup_completed_receipts: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM public.cmd_receipt
         WHERE org_id = $1 AND idempotency_key = 'idem_pg19_party_dup_fail' AND status = 'COMPLETED'",
    )
    .bind(org_id.as_str())
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        dup_completed_receipts, 0,
        "Blocker 2 regression: failed subject creation MUST NOT cache a COMPLETED 201 cmd_receipt"
    );
    let (st_dup2, raw_dup2, _) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/parties",
        &[
            ("Authorization", "Bearer tok_pg_acct"),
            ("Idempotency-Key", "idem_pg19_party_dup_fail"),
        ],
        Some(dup_body),
    )
    .await?;
    assert_ne!(
        st_dup2,
        StatusCode::CREATED,
        "Blocker 2 regression: retry with same Idempotency-Key MUST NOT replay cached 201 Created: raw={raw_dup2}"
    );

    // Seed an expired CANDIDATE_30D subject on PG, and register a standing retention mandate via
    // production HTTP `POST /api/v1/org/pii/retention-mandates` (persisted atomically to disk, Major 6!).
    let exp_pg_sid = "pii_01J00000000000000000000699".to_owned();
    let seed_ctx = TenantCtx {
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
    state1
        .pii_vault
        .create_person_subject_for_ctx(
            &seed_ctx,
            Arc::clone(&state1.custody),
            exp_pg_sid.clone(),
            None,
            SubjectCategory::Candidate,
            RetentionBasis::Candidate30d,
            Some(yesterday_iso.clone()),
            false,
            false,
            Zeroizing::new(r#"{"fio":"Кандидат ПГ Истёкший"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79997770099"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            yesterday_iso,
        )
        .await
        .map_err(|e| e.to_string())?;

    let (st_mnd, raw_mnd, json_mnd) = http_call(
        addr1,
        Method::POST,
        "/api/v1/org/pii/retention-mandates",
        &[
            ("Authorization", "Bearer tok_pg_admin"),
            ("Idempotency-Key", "idem_pg19_mandate_0001"),
            ("X-Human-Actor-Proof", "mfa_pg_admin"),
        ],
        Some(json!({
            "mandateId": "mnd_pg19_prod_001",
            "validFromSecs": now_secs - 60,
            "validUntilSecs": now_secs + 7200
        })),
    )
    .await?;
    assert_eq!(st_mnd, StatusCode::CREATED, "raw={raw_mnd}");
    assert_eq!(json_mnd["data"]["mandateId"], "mnd_pg19_prod_001");
    assert!(
        mandates_path.exists(),
        "Major 6: retention mandate MUST be persisted durably on disk across restarts"
    );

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

    // --- INSTANCE 2: Fresh process restart against SAME PG + SAME external keyring/signers/mandates! ---
    let state2 = boot_instance(pg_cfg.clone()).await?;
    assert_eq!(
        state2.pii_vault.registered_mandates().len(),
        1,
        "Major 6: persisted retention mandate MUST reload automatically on fresh server boot"
    );
    let listener2 = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr2 = listener2.local_addr().map_err(|e| e.to_string())?;
    let app2 = build_router(Arc::clone(&state2));
    let srv2 = tokio::spawn(async move {
        let _ = axum::serve(listener2, app2).await;
    });

    // Major 6: Production scheduler tick on Instance 2 sweeps real PG org using the persisted
    // mandate loaded at boot (0 test hooks!), shredding `exp_pg_sid` and write-ahead appending to WORM!
    let pg_sched_reports = run_scheduled_expiry_tick(state2.as_ref(), now_secs)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(pg_sched_reports.len(), 1);
    assert!(
        pg_sched_reports[0]
            .shredded_subject_ids
            .contains(&exp_pg_sid),
        "Major 6: scheduler tick after restart MUST shred expired PG subject"
    );
    assert!(
        !pg_sched_reports[0]
            .shredded_subject_ids
            .contains(&created_sid),
        "held subject MUST NOT be shredded by scheduler"
    );
    let exp_pg_status: String = sqlx::query_scalar(
        "SELECT vault_status FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2",
    )
    .bind(org_id.as_str())
    .bind(&exp_pg_sid)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(exp_pg_status, "CRYPTO_SHREDDED");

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

    // Blocker 7 + Blocker 6: Consent withdrawal on Instance 2 works purely from loaded production
    // signer config AND write-ahead fsyncs external signed WORM history BEFORE PG DB commit!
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

    srv2.abort();
    drop(state2);

    // --- INSTANCE 3: Ordinary restart 1 hour later (ZERO artificial future checkpointing!) ---
    let state3 = boot_instance(pg_cfg.clone()).await?;
    let ordinary_restart_boot_ms = (now_secs + 3600) * 1000;
    let verified_orgs = state3
        .verify_all_hosted_orgs_on_boot(Some(pod_id), ordinary_restart_boot_ms)
        .await
        .map_err(|p| {
            format!(
                "Blocker 6: ordinary restart 1h later MUST pass with intact pre-restart WORM history: {}",
                p.detail
            )
        })?;
    assert_eq!(verified_orgs, 1);

    // Blocker 6 fail-closed check: Truncated / stale external WORM history behind DB's committed
    // destruction timestamp MUST fail closed at boot admission!
    let intact_worm_bytes = std::fs::read(&worm_path).map_err(|e| e.to_string())?;
    let worm_sk =
        aifina_api::pii_vault_runtime::load_or_init_external_signing_key(&worm_key_path, false)
            .map_err(|e| e.to_string())?;
    let stale_history = aifina_org::pii_vault::SignedWormActHistory::build_signed(
        (now_secs - 3600) * 1000,
        &[],
        &worm_sk,
    )
    .map_err(|e| e.to_string())?;
    stale_history
        .save_atomic_jcs(&worm_path)
        .map_err(|e| e.to_string())?;
    let boot_stale_err = state3
        .verify_all_hosted_orgs_on_boot(Some(pod_id), ordinary_restart_boot_ms)
        .await
        .err()
        .ok_or(
            "Blocker 6: verify_all_hosted_orgs_on_boot MUST fail closed when WORM history is stale/behind DB",
        )?;
    assert_eq!(boot_stale_err.code, "aifina.sys.fenced_reconciliation");

    // Restore intact external WORM history -> boot passes cleanly and scans BOTH committed acts!
    std::fs::write(&worm_path, &intact_worm_bytes).map_err(|e| e.to_string())?;
    let verified_after_restore = state3
        .verify_all_hosted_orgs_on_boot(Some(pod_id), ordinary_restart_boot_ms)
        .await
        .map_err(|p| {
            format!(
                "boot admission should pass after restoring intact WORM: {}",
                p.detail
            )
        })?;
    assert_eq!(verified_after_restore, 1);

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
    let rep = state3
        .pii_vault
        .verify_and_replay_worm_history_for_org(&boot_ctx, 0)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(rep.verified_acts_scanned, 2);
    assert_eq!(rep.already_applied_count, 2);

    // Blocker 6 live PG 19 crash-between-WORM-and-DB-commit proof:
    // Seed a 3rd expired subject, run destruction with `CrashBoundary::AfterWormBeforeDbCommit`
    // (external WORM fsyncs BEFORE Phase 4 PG DB commit!), verify PG DB is still uncommitted while
    // external WORM already holds the act, then run boot admission (`verify_all_hosted_orgs_on_boot`)
    // and prove boot replay completes the destruction on PostgreSQL 19 BEFORE traffic opens!
    let crash_pg_sid = "pii_01J00000000000000000000698".to_owned();
    let crash_yesterday = utc_date_from_epoch_secs(now_secs)
        .parse::<jiff::civil::Date>()
        .map_err(|e| e.to_string())?
        .checked_sub(1.day())
        .map_err(|e| e.to_string())?
        .to_string();
    state3
        .pii_vault
        .create_person_subject_for_ctx(
            &boot_ctx,
            Arc::clone(&state3.custody),
            crash_pg_sid.clone(),
            None,
            SubjectCategory::Candidate,
            RetentionBasis::Candidate30d,
            Some(crash_yesterday.clone()),
            false,
            false,
            Zeroizing::new(r#"{"fio":"Краш Ворм ПГ"}"#.as_bytes().to_vec()),
            Zeroizing::new(br#"{"phone":"+79997770098"}"#.to_vec()),
            vec![],
            now_secs * 1000,
            crash_yesterday,
        )
        .await
        .map_err(|e| e.to_string())?;
    let signer = state3
        .pii_vault
        .resolve_responsible_signer(admin_actor.as_str())
        .map_err(|e| e.to_string())?;
    let aifina_api::pii_vault_runtime::ResolvedPiiVaultStore::Pg(pg_store) = state3
        .pii_vault
        .store_for_ctx(&boot_ctx)
        .map_err(|e| e.to_string())?
    else {
        return Err("expected PG store".to_owned());
    };
    let crash_svc = state3
        .pii_vault
        .service_for_signer(
            pg_store,
            Arc::clone(&state3.custody),
            signer.signing_key.clone(),
        )
        .map_err(|e| e.to_string())?;
    let crash_authz = aifina_org::pii_vault::PiiVaultAuthzContext {
        org_id: org_id.clone(),
        actor_id: admin_actor.to_string(),
        actor_kind: ActorKind::Human,
        can_read_subject: true,
        can_read_statutory_archive: true,
        can_shred_subject: true,
        human_proof: Some(HumanActorProof {
            actor_user_id: admin_actor.clone(),
            session_id: admin_ses.clone(),
            proof_token: "mfa_pg_admin".to_owned(),
            issued_at_epoch_seconds: now_secs,
            max_age_seconds: 300,
        }),
        now_epoch_secs: now_secs,
    };
    let crash_res = aifina_store_pg::with_pg_custody_context(
        boot_ctx.clone(),
        false,
        crash_svc.shred_subject_all_keys(
            &crash_authz,
            &crash_pg_sid,
            aifina_org::pii_vault::DestructionReasonCode::RetentionExpired,
            vec![signer.to_rkn179_signer()],
            "cmd_pg_crash_after_worm",
            Some(aifina_org::pii_vault::CrashBoundary::AfterWormBeforeDbCommit),
        ),
    )
    .await;
    assert!(
        crash_res.is_err(),
        "injected crash after WORM fsync before PG commit must return error"
    );
    let status_before_boot: String = sqlx::query_scalar(
        "SELECT vault_status FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2",
    )
    .bind(org_id.as_str())
    .bind(&crash_pg_sid)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_ne!(
        status_before_boot, "CRYPTO_SHREDDED",
        "PG DB must not yet be committed before boot replay"
    );
    // Boot admission replays the pre-commit WORM act onto PG BEFORE traffic opens!
    let verified_after_crash = state3
        .verify_all_hosted_orgs_on_boot(Some(pod_id), ordinary_restart_boot_ms)
        .await
        .map_err(|p| format!("boot replay after WORM crash failed: {}", p.detail))?;
    assert_eq!(verified_after_crash, 1);
    let status_after_boot: String = sqlx::query_scalar(
        "SELECT vault_status FROM public.pii_vault_subject WHERE org_id = $1 AND id = $2",
    )
    .bind(org_id.as_str())
    .bind(&crash_pg_sid)
    .fetch_one(&su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(
        status_after_boot, "CRYPTO_SHREDDED",
        "Blocker 6: PG boot replay MUST finish pre-commit WORM destruction before traffic opens"
    );

    let _ = std::fs::remove_dir_all(&base_dir);
    Ok(())
}
