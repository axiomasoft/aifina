//! Live `Axum 0.8` (`127.0.0.1:0`) E2E suite for P2.5:
//! - `POST /api/v1/org/pii/subjects/{subjectId}/revoke` under active `402-FZ` hold -> RFC 9457
//!   `HTTP 423 aifina.archive.legal_hold_locked` (JCS) for full shred, `HTTP 200` partial
//!   `OPT_OPERATIONAL_DEK` destruction for consent withdrawal, and `HTTP 403
//!   aifina.auth.ai_execution_forbidden` for `ActorKind::Ai`.
//! - Live `POST /api/v1/ledger/manual-operations` with RF passport/SNILS in `description` ->
//!   intercepted by `PiiLedgerSanitizerMiddleware` in shared `CommandBus` (`HTTP 422`,
//!   `pii_raw_leak_in_ledger_forbidden`, zero echoed PII, zero committed writes).
//! - Live `POST /api/v1/org/parties` (`kind = 'person'`) -> persists `Физлицо #<party_id>` and
//!   encrypts PII in `pii_vault_cipher`.
//! - Live `crypto_shredding_scheduler` expiry sweep on `CANDIDATE_30D` + locked subject control.

#![forbid(unsafe_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_api::pii_vault_runtime::ServerPiiVaultStore;
use aifina_api::workers::crypto_shredding_scheduler::run_expiry_sweep_for_org;
use aifina_api::{ApiConfig, ApiState, BearerSession, build_router};
use aifina_authz::{SodGovernanceMode, UserRoleAssignment};
use aifina_core::{ActorId, ActorKind, OrgId, SessionId, TenantId, canonicalize_jcs_string};
use aifina_org::pii_vault::retention::utc_date_from_epoch_secs;
use aifina_org::pii_vault::{
    PII_LEAK_VIOLATION_CODE, RetentionBasis, SubjectCategory, VaultStatus,
};
use aifina_ports::HumanActorProof;
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode};
use hyper_util::rt::TokioIo;
use jiff::ToSpan;
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;

fn now_utc_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1_760_000_000, |d| d.as_secs()),
    )
    .unwrap_or(1_760_000_000)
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
    let shred_ses =
        SessionId::parse("ses_01J00000000000000000000501").map_err(|e| e.to_string())?;
    let ai_ses = SessionId::parse("ses_01J00000000000000000000502").map_err(|e| e.to_string())?;
    let acct_ses = SessionId::parse("ses_01J00000000000000000000503").map_err(|e| e.to_string())?;

    for (uid, role) in [
        (shred_actor.as_str(), "builtin.instance_admin"),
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

    state.register_bearer_session(
        "tok_shredder",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_id.clone(),
            actor_id: shred_actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: shred_ses.clone(),
            active_role_id: "instance_admin".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );
    state.register_bearer_session(
        "tok_acct",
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
        "tok_ai",
        BearerSession {
            tenant_id: ten_id,
            org_id: org_id.clone(),
            actor_id: ai_actor,
            actor_kind: ActorKind::Ai,
            session_id: ai_ses,
            active_role_id: "instance_admin".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: shred_actor.clone(),
        session_id: shred_ses.clone(),
        proof_token: "mfa_shred_proof".to_owned(),
        issued_at_epoch_seconds: now_secs,
        max_age_seconds: 300,
    });
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: acct_actor.clone(),
        session_id: acct_ses.clone(),
        proof_token: "mfa_acct_proof".to_owned(),
        issued_at_epoch_seconds: now_secs,
        max_age_seconds: 300,
    });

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
            r#"{"fio":"Сотрудник Холда"}"#.as_bytes().to_vec(),
            br#"{"phone":"+79995550001"}"#.to_vec(),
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
            r#"{"fio":"Кандидат Истёкший"}"#.as_bytes().to_vec(),
            br#"{"phone":"+79995550002"}"#.to_vec(),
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

    // 3. Consent withdrawal on held subject -> HTTP 200, partial OPT_OPERATIONAL_DEK act, RESTRICTED_LEGAL_HOLD!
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

    // 4. Live POST /api/v1/ledger/manual-operations with RF passport & SNILS in description ->
    //    intercepted by PiiLedgerSanitizerMiddleware (HTTP 422, 0 echoed PII, 0 committed writes)!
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
    assert!(
        !raw_leak.contains("4512 345678"),
        "raw passport MUST NOT be echoed"
    );
    assert!(
        !raw_leak.contains("112-233-445 95"),
        "raw SNILS MUST NOT be echoed"
    );
    let has_code = json_leak["violations"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|v| v["code"] == PII_LEAK_VIOLATION_CODE));
    assert!(
        has_code,
        "expected violation code {PII_LEAK_VIOLATION_CODE}, got {raw_leak}"
    );
    assert_eq!(
        state
            .committed_business_writes
            .load(std::sync::atomic::Ordering::SeqCst),
        writes_before,
        "leaking command MUST leave 0 committed writes"
    );

    // 5. Live POST /api/v1/org/parties (kind='person') -> persists `Физлицо #<party_id>` & encrypts PII!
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
                "phone": "+79995550055"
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

    // 6. Scheduler worker sweeps expired CANDIDATE_30D (`exp_sid`) while leaving `held_sid` intact!
    let ServerPiiVaultStore::Sqlite(sqlite_store) =
        state.pii_vault.current_store().map_err(|e| e.to_string())?
    else {
        return Err("expected standalone sqlite store".to_owned());
    };
    let svc = state
        .pii_vault
        .service_for(Arc::clone(&sqlite_store), Arc::clone(&state.custody));
    let signers = state.pii_vault.default_signer_for(shred_actor.as_str());
    let sweep = run_expiry_sweep_for_org(
        sqlite_store.as_ref(),
        &svc,
        &org_id,
        &shred_actor,
        &shred_ses,
        &signers,
        now_secs,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(sweep.shredded_subject_ids.contains(&exp_sid));
    assert!(!sweep.shredded_subject_ids.contains(&held_sid));

    let (exp_after, _, _, _) = aifina_org::pii_vault::PiiVaultStore::load_subject_state(
        sqlite_store.as_ref(),
        org_id.as_str(),
        &exp_sid,
    )
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(exp_after.vault_status, VaultStatus::CryptoShredded);

    srv.abort();
    shutdown.cancel();
    Ok(())
}
