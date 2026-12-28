//! HTTP integration tests for B63a / Z153 EDO reply queueing, gateway-offline refusal,
//! signed-content HumanActorProof enforcement, duplicate-job prevention, recovery by key,
//! separate operator acceptance/rejection preservation, and rollback gate.
use super::*;
use aifina_core::ProblemDetails;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;
use aifina_store_sqlite::{
    edo_repo::SqliteEdoStore,
    engines::edo_commands::{Change, EdoWorkStore, Envelope},
    engines::edo_sync_worker::EdoRuntime,
    local_vault_cas_adapter::LocalVaultCasAdapter,
};

#[derive(Default)]
struct RecordingOperator {
    posts: Mutex<Vec<String>>,
    post_count: AtomicUsize,
}

impl EgressPort for RecordingOperator {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            let url = reqwest::Url::parse(&r.target_uri).expect("operator url");
            if url.path() == "/V4/PostMessagePatch" {
                self.post_count.fetch_add(1, Ordering::AcqRel);
                self.posts.lock().expect("posts").push(r.target_uri.clone());
                let body = br#"{"MessageId":"msg-1","Entities":[{"EntityId":"reply-1"}]}"#.to_vec();
                return Ok(EgressResponse {
                    status_code: 200,
                    headers: Default::default(),
                    body_bytes: body,
                });
            }
            Err(ProblemDetails::from_code(
                "unexpected",
                format!("unexpected operator path: {}", url.path()),
            ))
        })
    }
}

#[tokio::test]
async fn edo_reply_queue_offline_proof_recovery_and_rollback() -> Result<(), Error> {
    let mut f = setup_schema(true, true).await?;
    let mut session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    f.state.set_policy_epoch(&f.org, 7);
    session.policy_epoch = 7;

    let mut viewer = session.clone();
    viewer.actor_id = ActorId::generate();
    viewer.session_id = SessionId::generate();
    viewer.active_role_id = "viewer".into();
    viewer.policy_epoch = 7;

    let mut revoked = session.clone();
    revoked.session_id = SessionId::generate();
    revoked.policy_epoch = 8;

    let mut narrow = session.clone();
    narrow.actor_id = ActorId::generate();
    narrow.session_id = SessionId::generate();
    narrow.policy_epoch = 7;
    narrow.visible_direction_ids = "dir_other".into();

    let org_b = OrgId::generate();
    f.state.set_policy_epoch(&org_b, 7);
    let mut session_b = session.clone();
    session_b.org_id = org_b.clone();
    session_b.session_id = SessionId::generate();

    let now = jiff::Timestamp::now().as_second();
    for (tok, sess, bound_op) in [
        ("edo-op", &session, Some("edo.envelope.stage_reply")),
        ("edo-signer", &session, Some("edo.document.sign_ukep")),
        ("edo-wrong-bound", &session, Some("payment.create")),
        ("edo-viewer", &viewer, Some("edo.envelope.stage_reply")),
        ("edo-narrow", &narrow, Some("edo.envelope.stage_reply")),
        ("edo-p8", &revoked, Some("edo.envelope.stage_reply")),
        ("edo-org-b", &session_b, Some("edo.envelope.stage_reply")),
    ] {
        f.state.register_bearer_session(tok, sess.clone());
        f.state.register_human_actor_proof(HumanActorProof {
            actor_user_id: sess.actor_id.clone(),
            session_id: sess.session_id.clone(),
            proof_token: tok.into(),
            issued_at_epoch_seconds: now,
            max_age_seconds: 300,
        });
        f.state.authz.register_verified_mfa(
            tok,
            aifina_authz::TrustedMfaEvidence {
                actor_user_id: sess.actor_id.clone(),
                session_id: sess.session_id.clone(),
                factor_kind: "webauthn_passkey".into(),
                verified: true,
                issued_at_epoch_seconds: now,
                payment_scope: None,
                bound_operation: bound_op.map(str::to_owned),
                bound_amount_minor: None,
                bound_account: None,
            },
        );
    }
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: "edo-narrow-role".into(),
            org_id: f.org.clone(),
            user_id: narrow.actor_id.to_string(),
            role_id: PersonaId::ChiefAccountant.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "narrow scope check".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: "edo-org-b-role".into(),
            org_id: org_b.clone(),
            user_id: session_b.actor_id.to_string(),
            role_id: PersonaId::ChiefAccountant.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "org b isolation".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;

    // Provision B61 signing contour (prepare-sign + submit-signature) so Z153 uses a verified
    // B61 CAdES-X Long Type 1 signature and signed original ref instead of synthetic placeholders.
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use ed25519_dalek::{Signer, SigningKey};
    use aifina_testkit::signature_claims_scenario::{ENV, Services, VAULT, provision};

    const SIGN_ORIGIN: &str = "https://sign.test";
    let cert_thumb = "ab".repeat(32);
    let cert_key = SigningKey::from_bytes(&[52; 32]);
    let device_key_b64 = URL_SAFE_NO_PAD.encode(cert_key.verifying_key().as_bytes());
    let issuer_key = SigningKey::from_bytes(&[23; 32]);
    let devices = crate::routes::ukep::device::Devices::new(
        issuer_key.clone(),
        serde_json::from_value(json!([{
            "origin": SIGN_ORIGIN,
            "actorId": session.actor_id,
            "orgId": f.org,
            "deviceKey": device_key_b64
        }]))?,
    )?;
    let ukep_services = Arc::new(Services::default());
    let ukep_cfg = json!({
        "signers": [{
            "actorId": session.actor_id,
            "orgId": f.org,
            "principalInn": "7700000001",
            "certThumbprint": cert_thumb,
            "vaultId": VAULT,
            "requiresMandate": true
        }],
        "mandateDir": f._dir.path(),
        "libcadesPath": "",
        "skziProduct": "fixture",
        "skziVersion": "1",
        "tsaUrl": "",
        "cprrUrl": "https://registry.test/check",
        "cprrPin": "12".repeat(32)
    });
    let ukep_runtime = aifina_store_sqlite::engines::ukep::Runtime::new(
        serde_json::from_value(ukep_cfg)?,
        issuer_key,
        ukep_services.clone(),
        ukep_services.clone(),
    )?
    .with_provider(ukep_services);

    let env_id = ENV;
    let doc_id = aifina_core::DocumentId::generate();
    let cas = Arc::new(LocalVaultCasAdapter::new(
        f._dir.path().join("cas"),
        Zeroizing::new([3; 32]),
    )?);
    let sign_ctx = TenantCtx {
        tenant_id: session.tenant_id.clone(),
        org_id: f.org.clone(),
        actor_id: session.actor_id.clone(),
        actor_kind: ActorKind::Human,
        active_role_id: session.active_role_id.clone(),
        session_id: session.session_id.clone(),
        correlation_id: aifina_core::CommandReceiptId::generate(),
        policy_epoch: session.policy_epoch,
        staff_epoch: 0,
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let custody_refs_jcs = provision(&sign_ctx, cas.as_ref(), f._dir.path()).await?;

    {
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "INSERT OR IGNORE INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000840','USD','840',2,'HALF_UP','HALF_UP',0)",
            [],
        )?;
        tx.conn()?.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,0,'org-b','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            (org_b.as_str(), session_b.tenant_id.as_str()),
        )?;
        tx.conn()?.execute(
            "INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES(?1,?2,?2,?3,X'01',1)",
            (f.org.as_str(), VAULT, "aa".repeat(32)),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_header(id,org_id,created_at,doc_type,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,draft_revision) VALUES(?1,?2,1000,'UPD_503',1000,'2026-12-01','DRAFT','USD',100,20,'NATIVE','{}',1)",
            (doc_id.as_str(), f.org.as_str()),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_primary_header(org_id,id,primary_kind,economic_date,doc_signed_on,currency_code,minor_exponent,net_minor,vat_minor,gross_minor) VALUES(?1,?2,'UPD_503','2026-12-01','2026-12-01','USD',2,80,20,100)",
            (f.org.as_str(), doc_id.as_str()),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,document_id,counterparty_participant_id,message_id,entity_id) VALUES(?1,?2,'DIADOC','box-1',?3,'2BM-party','msg-1','ent-1')",
            (f.org.as_str(), env_id, doc_id.as_str()),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES(?1,?2,'IN_RECEIVED_RAW',?3)",
            (f.org.as_str(), env_id, custody_refs_jcs.as_str()),
        )?;
        tx.commit()?;
    }

    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.signing_devices = Some(devices);
    state.ukep = Some(Arc::new(ukep_runtime));
    state.custody = cas.clone();
    f.app = build_router(f.state.clone());

    let sign_post = async |path: String,
                           key: &str,
                           body: &Value,
                           extra: Vec<(&str, String)>|
           -> Result<(u16, Value), Error> {
        let mut req = Request::post(path)
            .header("authorization", "Bearer edo-signer")
            .header("idempotency-key", key)
            .header("origin", SIGN_ORIGIN)
            .header("x-signing-device", &device_key_b64)
            .header("x-human-actor-proof", "edo-signer")
            .header("content-type", "application/json");
        for (k, v) in extra {
            req = req.header(k, v);
        }
        let resp = f
            .app
            .clone()
            .oneshot(req.body(Body::from(canonicalize_jcs_bytes(body)?))?)
            .await?;
        let status = resp.status().as_u16();
        let raw = resp.into_body().collect().await?.to_bytes();
        let parsed: Value = serde_json::from_slice(&raw)?;
        Ok((status, parsed))
    };

    // Execute real B61 prepare-sign -> submit-signature -> GET /api/v1/edo/signatures.
    let binding = json!({
        "documentRevision": "rev-1",
        "recipient": "2BM-party",
        "title": "UPD_BUYER_TITLE",
        "mandateVersion": "doc_01J00000000000000000000323",
        "amount": {"minor": "10001", "currency": "USD"}
    });
    let (st, prep) = sign_post(
        format!("/api/v1/edo/envelopes/{env_id}/prepare-sign"),
        "z153-b61-prepare-001",
        &json!({"binding": binding, "certThumbprint": cert_thumb}),
        vec![],
    )
    .await?;
    assert_eq!(st, 200, "{prep}");
    let intent = prep["data"]["signingIntent"]
        .as_str()
        .ok_or("signingIntent")?
        .to_owned();
    let challenge = prep["data"]["challenge"].clone();
    let sig_payload = json!({
        "cmsBytes": [98, 101, 115],
        "certThumbprintStribog": cert_thumb,
        "signedAtEpochSeconds": now
    });
    let approval = URL_SAFE_NO_PAD.encode(
        cert_key
            .sign(&canonicalize_jcs_bytes(
                &json!({"intent": intent, "signature": sig_payload}),
            )?)
            .to_bytes(),
    );
    let (st, submitted) = sign_post(
        format!("/api/v1/edo/envelopes/{env_id}/submit-signature"),
        "z153-b61-submit-001",
        &json!({
            "challenge": challenge,
            "signature": sig_payload,
            "binding": binding,
            "certThumbprint": cert_thumb
        }),
        vec![
            ("x-signing-intent", intent),
            ("x-signing-approval", approval),
        ],
    )
    .await?;
    assert_eq!(st, 200, "{submitted}");

    let sig_resp = f
        .app
        .clone()
        .oneshot(
            Request::get(format!("/api/v1/edo/signatures?envelopeId={env_id}"))
                .header("authorization", "Bearer edo-op")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(sig_resp.status().as_u16(), 200);
    let sig_json: Value =
        serde_json::from_slice(&sig_resp.into_body().collect().await?.to_bytes())?;
    let sig_row = sig_json["data"]
        .as_array()
        .and_then(|rows| rows.first())
        .ok_or("B61 verified signature row")?;
    assert_eq!(sig_row["cades_level"], "CADES_X_LONG_TYPE1");
    let sig_id = sig_row["id"].as_str().ok_or("sig id")?;
    let orig_refs: Vec<String> =
        serde_json::from_str(sig_row["signed_original_refs_jcs"].as_str().ok_or("refs")?)?;
    let legacy_xml = aifina_ports::CustodyBlobRef(
        orig_refs
            .into_iter()
            .next()
            .ok_or("B61 signed original ref")?,
    );
    let cms_der: Vec<u8> = {
        let tx = f.host.begin_immediate_write().await?;
        let der: Vec<u8> = tx.conn()?.query_row(
            "SELECT cms_der FROM doc_ukep_signature WHERE org_id=?1 AND id=?2",
            (f.org.as_str(), sig_id),
            |r| r.get(0),
        )?;
        tx.commit()?;
        der
    };
    let legacy_sig = cas
        .put_immutable_blob(&f.org, &cms_der, "application/octet-stream", "b61-cms-xlt1")
        .await?
        .blob_ref;

    let send_post = async |app: &Router,
                           path: &str,
                           token: &str,
                           key: &str,
                           proof: Option<&str>,
                           body: &Value|
           -> Result<(u16, axum::http::HeaderMap, Value), Error> {
        let mut req = Request::post(path)
            .header("authorization", format!("Bearer {token}"))
            .header("idempotency-key", key)
            .header("content-type", "application/json");
        if let Some(p) = proof {
            req = req.header("x-human-actor-proof", p);
        }
        let resp = app
            .clone()
            .oneshot(req.body(Body::from(canonicalize_jcs_bytes(body)?))?)
            .await?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let raw = resp.into_body().collect().await?.to_bytes();
        Ok((status, headers, serde_json::from_slice(&raw)?))
    };
    let send_get = async |app: &Router, path: &str, token: &str| -> Result<(u16, Value), Error> {
        let resp = app
            .clone()
            .oneshot(
                Request::get(path)
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())?,
            )
            .await?;
        let status = resp.status().as_u16();
        let raw = resp.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&raw)?))
    };
    let count_deliveries = async || -> Result<i64, Error> {
        let tx = f.host.begin_immediate_write().await?;
        let n: i64 = tx.conn()?.query_row(
            "SELECT count(*) FROM doc_edo_delivery WHERE org_id=?1",
            [f.org.as_str()],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok(n)
    };

    let reply_path = format!("/api/v1/edo/envelopes/{env_id}/universal-message");
    let signed_payload = json!({
        "code": "US1999",
        "legacyReceipt": [legacy_xml, legacy_sig]
    });

    // 1. Offline gateway (s.edo == None) refuses BEFORE queueing and reports lastExchangeAt=never.
    let (st, _, offline) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        "z153-offline-001",
        Some("edo-op"),
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 503, "{offline}");
    assert_eq!(offline["code"], "aifina.edo.unavailable");
    assert!(
        offline["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("lastExchangeAt=never")
    );
    assert!(
        offline["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("queued=false")
    );
    assert_eq!(count_deliveries().await?, 0);

    // Wire operator runtime + custody for remaining checks.
    let operator = Arc::new(RecordingOperator::default());
    let mut validator = aifina_xml_xsd::Libxml2XsdValidator::new();
    validator.register_schema(
        "ON_UNIVSOOB_1_997_00_05_01_01",
        r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="УниверсальноеСообщение" type="xs:anyType"/></xs:schema>"#
            .as_bytes()
            .to_vec(),
    );
    let box_cfg = json!([{
        "orgId": f.org,
        "mailbox": {"operatorCode": "DIADOC", "boxId": "box-1"},
        "endpoint": "https://operator.test",
        "pin": "11".repeat(32),
        "initialCursor": json!({"afterIndexKey": ""}).to_string()
    }]);
    let runtime = EdoRuntime {
        mailboxes: serde_json::from_value(box_cfg)?,
        egress: operator.clone(),
        validator: Arc::new(validator),
    };
    let store = Arc::new(SqliteEdoStore(f.host.clone(), f.store.1.clone()));
    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.edo = Some(Arc::new((runtime, store.clone())));
    state.custody = cas.clone();
    f.app = build_router(f.state.clone());

    // 2. Sync vs reply separation: sync rejects reply-only fields.
    let (st, _, bad_sync) = send_post(
        &f.app,
        "/api/v1/edo/sync/trigger",
        "edo-op",
        "z153-bad-sync-001",
        Some("edo-op"),
        &json!({"operatorCode": "DIADOC", "boxId": "box-1", "code": "US1999"}),
    )
    .await?;
    assert_eq!(st, 422, "{bad_sync}");
    assert_eq!(bad_sync["code"], "aifina.edo.invalid");
    assert_eq!(count_deliveries().await?, 0);

    // 3. Dual-receipt required before 2027-01-11 cutoff; signed content requires human proof + bound op.
    let (st, _, no_legacy) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        "z153-no-legacy-001",
        Some("edo-op"),
        &json!({"code": "US1999"}),
    )
    .await?;
    assert_eq!(st, 422, "{no_legacy}");
    assert_eq!(no_legacy["code"], "aifina.edo.invalid");

    let (st, _, no_proof) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        "z153-no-proof-001",
        None,
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 403, "{no_proof}");
    assert_eq!(no_proof["code"], "aifina.auth.ai_execution_forbidden");

    let (st, _, wrong_bound) = send_post(
        &f.app,
        &reply_path,
        "edo-wrong-bound",
        "z153-wrong-bound-001",
        Some("edo-wrong-bound"),
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 403, "{wrong_bound}");
    assert_eq!(wrong_bound["code"], "aifina.auth.ai_execution_forbidden");

    let (st, _, viewer_denied) = send_post(
        &f.app,
        &reply_path,
        "edo-viewer",
        "z153-viewer-001",
        Some("edo-viewer"),
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 403, "{viewer_denied}");
    assert_eq!(count_deliveries().await?, 0);

    // 4. Valid signed reply is queued once and returns jobId + deliveryConfirmed=false.
    let attempt_key = "z153-reply-ok-0001";
    let (st, headers, queued) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        attempt_key,
        Some("edo-op"),
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 202, "{queued}");
    assert_eq!(
        headers
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("false")
    );
    let job_id = queued["data"]["jobId"].as_str().ok_or("jobId")?;
    assert_eq!(queued["data"]["aggregateId"], job_id);
    assert_eq!(queued["data"]["status"], "QUEUED");
    assert_eq!(queued["data"]["deliveryConfirmed"], false);
    assert_eq!(count_deliveries().await?, 1);

    // 5. Duplicate job for same recipient and reply version with a DIFFERENT key is rejected (409).
    let (st, _, dup) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        "z153-reply-dup-0002",
        Some("edo-op"),
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 409, "{dup}");
    assert_eq!(dup["code"], "aifina.edo.duplicate_delivery");
    assert!(dup["hint"].as_str().unwrap_or_default().contains(job_id));
    assert_eq!(count_deliveries().await?, 1);

    // 6. Simulate lost response: recover jobId via /api/v1/actions/{key}/result and /api/v1/edo/deliveries/{key}.
    let started = Instant::now();
    let (st, recovered) = send_get(
        &f.app,
        &format!("/api/v1/actions/{attempt_key}/result"),
        "edo-op",
    )
    .await?;
    let recovery_secs = started.elapsed().as_secs_f64();
    eprintln!("B63A_RECOVERY_SECS={recovery_secs:.6}");
    assert_eq!(st, 200, "{recovered}");
    assert_eq!(recovered["result"], "queued");
    assert_eq!(recovered["deliveryConfirmed"], false);
    assert_eq!(recovered["jobId"], job_id);
    assert_eq!(recovered["retryAllowed"], false);
    assert_eq!(recovered["cancelAllowed"], false);
    assert_eq!(recovered["policyEpoch"], 7);

    // Replay same idempotency key returns identical jobId without duplicating row.
    let (st, replay_headers, replayed) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        attempt_key,
        Some("edo-op"),
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 202, "{replayed}");
    assert_eq!(
        replay_headers
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(replayed["data"]["jobId"], job_id);
    assert_eq!(count_deliveries().await?, 1);

    // Wait for background operator dispatch to finish once.
    wait_for(
        &f.host,
        "SELECT count(*) FROM doc_edo_delivery WHERE delivery_key='z153-reply-ok-0001' AND state='DONE'",
    )
    .await?;
    assert_eq!(operator.post_count.load(Ordering::Acquire), 1);

    let (st, delivery_view) = send_get(
        &f.app,
        &format!("/api/v1/edo/deliveries/{attempt_key}"),
        "edo-op",
    )
    .await?;
    assert_eq!(st, 200, "{delivery_view}");
    assert_eq!(delivery_view["data"]["jobId"], job_id);
    assert_eq!(delivery_view["data"]["state"], "DONE");
    assert_eq!(delivery_view["data"]["deliveryConfirmed"], false);
    assert!(delivery_view["data"]["lastExchangeAt"].as_str().is_some());

    // 7. Record repeated operator acceptance + separate final rejection on the same document.
    let mut ctx = f.local.1.get().ok_or("ctx")?.clone();
    ctx.correlation_id = aifina_core::CommandReceiptId::generate();
    let sync_key = "z153-events-sync-001";
    let _ = f
        .state
        .command_bus
        .dispatch(
            &ctx,
            aifina_ports::CommandEnvelope {
                command_key: "edo.sync.trigger".into(),
                idempotency_key: sync_key.into(),
                payload: json!({"operatorCode": "DIADOC", "boxId": "box-1"}),
            },
        )
        .await?;
    let accept_event: Envelope = serde_json::from_value(json!({
        "documentId": doc_id,
        "participant": "2BM-party",
        "messageId": "msg-1",
        "entityId": "op-accept-1",
        "state": "OPERATOR_ACCEPTED",
        "custodyRefs": [legacy_xml.0],
    }))?;
    let reject_event: Envelope = serde_json::from_value(json!({
        "documentId": doc_id,
        "participant": "2BM-party",
        "messageId": "msg-1",
        "entityId": "final-reject-1",
        "state": "FINAL_REJECTED",
        "custodyRefs": [legacy_sig.0],
    }))?;
    store
        .apply(
            &ctx,
            sync_key,
            Change::Finish {
                expected: None,
                next: None,
                events: vec![accept_event.clone(), accept_event, reject_event],
                more: false,
            },
        )
        .await?;
    let (st, envs) = send_get(&f.app, "/api/v1/edo/envelopes", "edo-op").await?;
    assert_eq!(st, 200, "{envs}");
    let rows = envs["data"].as_array().ok_or("envelopes array")?;
    let accepted_rows: Vec<_> = rows
        .iter()
        .filter(|r| r["entity_id"] == "op-accept-1" && r["edo_state"] == "OPERATOR_ACCEPTED")
        .collect();
    let rejected_rows: Vec<_> = rows
        .iter()
        .filter(|r| r["entity_id"] == "final-reject-1" && r["edo_state"] == "FINAL_REJECTED")
        .collect();
    assert_eq!(accepted_rows.len(), 1);
    assert_eq!(rejected_rows.len(), 1);
    assert_eq!(accepted_rows[0]["document_id"], doc_id.as_str());
    assert_eq!(rejected_rows[0]["document_id"], doc_id.as_str());

    // 8. Rollback check: disable new sends (503) while keeping queue, titles, and history readable.
    f.state.edo_send_disabled.store(true, Ordering::Release);
    let (st, _, disabled) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        "z153-after-rollback-001",
        Some("edo-op"),
        &json!({"code": "US4002_INFO"}),
    )
    .await?;
    assert_eq!(st, 503, "{disabled}");
    assert_eq!(disabled["code"], "aifina.edo.send_disabled");
    assert_eq!(
        send_get(&f.app, "/api/v1/edo/deliveries", "edo-op")
            .await?
            .0,
        200
    );
    assert_eq!(
        send_get(&f.app, "/api/v1/edo/envelopes", "edo-op").await?.0,
        200
    );
    assert_eq!(
        send_get(
            &f.app,
            &format!("/api/v1/actions/{attempt_key}/result"),
            "edo-op"
        )
        .await?
        .0,
        200
    );
    f.state.edo_send_disabled.store(false, Ordering::Release);

    // 8b. HTTP GET /api/v1/edo/history verification (timestamps, viewer 403, narrowed 403, org B empty).
    let history_path = format!("/api/v1/edo/history?documentId={doc_id}");
    let (st, hist_ok) = send_get(&f.app, &history_path, "edo-op").await?;
    assert_eq!(st, 200, "{hist_ok}");
    assert_eq!(hist_ok["data"]["documentId"], doc_id.as_str());
    assert_eq!(hist_ok["data"]["recipient"], "2BM-party");
    assert_eq!(hist_ok["data"]["ledgerEffectsFromNotifications"], 0);
    assert_eq!(hist_ok["data"]["postingRequiresSeparateCommand"], true);
    let hist_receipts = hist_ok["data"]["receipts"]
        .as_array()
        .ok_or("history receipts")?;
    assert!(
        hist_receipts
            .iter()
            .any(|r| r["entityId"] == "op-accept-1" && r["occurredAt"].as_str().is_some())
    );
    assert!(
        hist_receipts
            .iter()
            .any(|r| r["entityId"] == "final-reject-1" && r["occurredAt"].as_str().is_some())
    );
    assert_eq!(send_get(&f.app, &history_path, "edo-viewer").await?.0, 403);
    let (st, narrow_hist) = send_get(&f.app, &history_path, "edo-narrow").await?;
    assert_eq!(st, 403, "{narrow_hist}");
    assert_eq!(narrow_hist["code"], "axioma.auth.permission_denied");
    let (st, org_b_hist) = send_get(&f.app, &history_path, "edo-org-b").await?;
    assert_eq!(st, 200, "{org_b_hist}");
    assert_eq!(
        org_b_hist["data"]["receipts"].as_array().map(Vec::len),
        Some(0)
    );
    assert!(org_b_hist["data"]["recipient"].is_null());
    assert!(org_b_hist["data"]["originalRef"].is_null());
    assert!(org_b_hist["data"]["scanRef"].is_null());
    assert!(org_b_hist["data"]["printedViewRef"].is_null());
    assert!(hist_ok["data"]["originalRef"].as_str().is_some());
    assert_eq!(
        hist_ok["data"]["printedViewRef"],
        json!(format!("/api/v1/docs/primary/{doc_id}/render-pdf"))
    );

    // 9. Policy epoch revocation (p7 -> p8) for action result (403) and stale session on history (409), plus cross-org isolation.
    f.state.set_policy_epoch(&f.org, 8);
    let (st, rev_err) = send_get(
        &f.app,
        &format!("/api/v1/actions/{attempt_key}/result"),
        "edo-p8",
    )
    .await?;
    assert_eq!(st, 403, "{rev_err}");
    assert_eq!(rev_err["code"], "aifina.auth.permission_revoked");
    let (st, stale_hist) = send_get(&f.app, &history_path, "edo-op").await?;
    assert_eq!(st, 409, "{stale_hist}");
    assert_eq!(stale_hist["code"], "aifina.auth.policy_epoch_stale");
    f.state.set_policy_epoch(&f.org, 7);

    let (st, org_b_del) = send_get(
        &f.app,
        &format!("/api/v1/edo/deliveries/{attempt_key}"),
        "edo-org-b",
    )
    .await?;
    assert_eq!(st, 404, "{org_b_del}");
    let (st, org_b_envs) = send_get(&f.app, "/api/v1/edo/envelopes", "edo-org-b").await?;
    assert_eq!(st, 200, "{org_b_envs}");
    assert_eq!(org_b_envs["data"].as_array().map(Vec::len), Some(0));

    // 10. Subsequent gateway-offline refusal shows the populated RFC 3339 lastExchangeAt.
    let saved_last = delivery_view["data"]["lastExchangeAt"]
        .as_str()
        .ok_or("lastExchangeAt")?;
    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.edo = None;
    f.app = build_router(f.state.clone());
    let (st, _, offline_again) = send_post(
        &f.app,
        &reply_path,
        "edo-op",
        "z153-offline-after-001",
        Some("edo-op"),
        &signed_payload,
    )
    .await?;
    assert_eq!(st, 503, "{offline_again}");
    assert_eq!(offline_again["code"], "aifina.edo.unavailable");
    assert!(
        offline_again["hint"]
            .as_str()
            .unwrap_or_default()
            .contains(&format!("lastExchangeAt={saved_last}"))
    );

    // Final count: 1 reply delivery job + 1 sync job for the operator events.
    assert_eq!(operator.post_count.load(Ordering::Acquire), 1);
    Ok(())
}
