//! HTTP integration tests for UKEP signature confirmation, mandate revocation,
//! multi-certificate selection, expired-challenge receipt reading, client-version
//! compatibility, cross-organization isolation, and prepare-rollback verification.
use super::*;
use crate::routes::action_results::ActionAttemptRecord;
use crate::routes::ukep::device::Devices;
use aifina_store_sqlite::{engines::ukep::Runtime, local_vault_cas_adapter::LocalVaultCasAdapter};
use std::sync::atomic::Ordering;
use std::time::Instant;

#[tokio::test]
async fn ukep_confirmation_mandate_revocation_receipt_reading_and_compatibility()
-> Result<(), Error> {
    use aifina_testkit::signature_claims_scenario::{DIGEST, ENV, Services, VAULT, provision};

    const ORIGIN: &str = "https://sign.test";
    const DENY: &str = "aifina.authz.access_denied";
    const INCOMPAT: &str = "aifina.contract.incompatible_version";
    const CERT1_THUMB: &str = "1111111111111111111111111111111111111111111111111111111111111111";
    const CERT2_THUMB: &str = "abababababababababababababababababababababababababababababababab";

    let mut f = setup_schema(true, true).await?;
    let mut session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    // Policy epoch p7 (active) -> later p8 (revoked) per scenario specification.
    f.state.set_policy_epoch(&f.org, 7);
    session.policy_epoch = 7;

    let mut session_revoked_epoch = session.clone();
    session_revoked_epoch.policy_epoch = 8;

    let mut session_viewer = session.clone();
    session_viewer.actor_id = ActorId::generate();
    session_viewer.session_id = SessionId::generate();
    session_viewer.policy_epoch = 7;
    session_viewer.active_role_id = "viewer".into();

    let org_b = OrgId::generate();
    f.state.set_policy_epoch(&org_b, 7);
    let mut session_org_b = session.clone();
    session_org_b.org_id = org_b.clone();
    session_org_b.session_id = SessionId::generate();

    let now = jiff::Timestamp::now().as_second();
    let cert1 = SigningKey::from_bytes(&[51; 32]);
    let cert2 = SigningKey::from_bytes(&[52; 32]);
    let key = |k: &SigningKey| URL_SAFE_NO_PAD.encode(k.verifying_key().as_bytes());
    let enrollment = |k: &SigningKey| {
        json!({
            "origin": ORIGIN,
            "actorId": session.actor_id,
            "orgId": f.org,
            "deviceKey": key(k)
        })
    };
    let issuer = SigningKey::from_bytes(&[23; 32]);
    let devices = Devices::new(
        issuer.clone(),
        serde_json::from_value(json!([enrollment(&cert1), enrollment(&cert2)]))?,
    )?;

    // Two enrolled certificates for the same actor/org (cert1 + cert2), with MChD 003 mandate required.
    let config = json!({
        "signers": [
            {
                "actorId": session.actor_id,
                "orgId": f.org,
                "principalInn": "7700000001",
                "certThumbprint": CERT1_THUMB,
                "vaultId": VAULT,
                "requiresMandate": true
            },
            {
                "actorId": session.actor_id,
                "orgId": f.org,
                "principalInn": "7700000001",
                "certThumbprint": CERT2_THUMB,
                "vaultId": VAULT,
                "requiresMandate": true
            }
        ],
        "mandateDir": f._dir.path(),
        "libcadesPath": "",
        "skziProduct": "fixture",
        "skziVersion": "1",
        "tsaUrl": "",
        "cprrUrl": "https://registry.test/check",
        "cprrPin": "12".repeat(32)
    });
    let services = Arc::new(Services::default());
    let runtime = Runtime::new(
        serde_json::from_value(config)?,
        issuer.clone(),
        services.clone(),
        services.clone(),
    )?
    .with_provider(services.clone());

    for (tok, sess) in [
        ("signer-p7", &session),
        ("signer-p8", &session_revoked_epoch),
        ("viewer-p7", &session_viewer),
        ("org-b-p7", &session_org_b),
    ] {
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
                bound_operation: Some("edo.document.sign_ukep".into()),
                bound_amount_minor: None,
                bound_account: None,
            },
        );
        f.state.register_bearer_session(tok, sess.clone());
    }
    f.state.authz.grant_role(
        UserRoleAssignment {
            id: "finance-org-b".into(),
            org_id: org_b.clone(),
            user_id: session_org_b.actor_id.to_string(),
            role_id: PersonaId::ChiefAccountant.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "owner".into(),
            grant_reason: "org b isolation check".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;

    let cas = Arc::new(LocalVaultCasAdapter::new(
        f._dir.path().join("cas"),
        Zeroizing::new([4; 32]),
    )?);
    let tenant_ctx = TenantCtx {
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
    let custody_refs_jcs = provision(&tenant_ctx, cas.as_ref(), f._dir.path()).await?;
    let expected_original_ref = serde_json::from_str::<Vec<String>>(&custody_refs_jcs)?
        .into_iter()
        .next()
        .ok_or("missing original custody ref")?;

    {
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "INSERT OR IGNORE INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES('cur_01J00000000000000000000840','USD','840',2,'HALF_UP','HALF_UP',0)",
            [],
        )?;
        tx.conn()?.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,0,'org-b','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            (org_b.as_str(), session_org_b.tenant_id.as_str()),
        )?;
        tx.conn()?.execute(
            "INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES(?1,?2,?2,?3,X'01',1)",
            (f.org.as_str(), VAULT, "aa".repeat(32)),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,counterparty_participant_id,message_id,entity_id) VALUES(?1,?2,'DIADOC','box','party','message','entity')",
            (f.org.as_str(), ENV),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES(?1,?2,'IN_RECEIVED_RAW',?3)",
            (f.org.as_str(), ENV, custody_refs_jcs.as_str()),
        )?;
        tx.commit()?;
    }

    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.signing_devices = Some(devices);
    state.ukep = Some(Arc::new(runtime));
    state.custody = cas.clone();
    f.app = build_router(f.state.clone());

    let root = format!("/api/v1/edo/envelopes/{ENV}");
    let send_post = async |req: axum::http::request::Builder,
                           body: &Value,
                           expected_status: u16|
           -> Result<(axum::http::HeaderMap, Value), Error> {
        let req = req
            .header("content-type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(body)?))?;
        let resp = f.app.clone().oneshot(req).await?;
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let raw = resp.into_body().collect().await?.to_bytes();
        let parsed: Value = serde_json::from_slice(&raw)?;
        assert_eq!(status, expected_status, "{parsed}");
        Ok((headers, parsed))
    };
    let send_get =
        async |req: axum::http::request::Builder, expected_status: u16| -> Result<Value, Error> {
            let req = req.body(Body::empty())?;
            let uri = req.uri().clone();
            let resp = f.app.clone().oneshot(req).await?;
            let status = resp.status().as_u16();
            let raw = resp.into_body().collect().await?.to_bytes();
            let parsed: Value = serde_json::from_slice(&raw)?;
            assert_eq!(status, expected_status, "{uri}: {parsed}");
            Ok(parsed)
        };
    let count_effects = async || -> Result<(i64, i64), Error> {
        let tx = f.host.begin_immediate_write().await?;
        let sigs: i64 = tx.conn()?.query_row(
            "SELECT count(*) FROM doc_ukep_signature WHERE org_id=?1 AND envelope_id=?2",
            (f.org.as_str(), ENV),
            |r| r.get(0),
        )?;
        let deliveries: i64 = tx.conn()?.query_row(
            "SELECT count(*) FROM doc_edo_delivery WHERE org_id=?1",
            [f.org.as_str()],
            |r| r.get(0),
        )?;
        tx.commit()?;
        Ok((sigs, deliveries))
    };

    // Z152: clean browser without signing device returns restriction + draftPath.
    let (_, clean_resp) = send_post(
        Request::post(format!("{root}/prepare-sign"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-clean-browser-001")
            .header("origin", ORIGIN)
            .header("x-human-actor-proof", "signer-p7"),
        &json!({}),
        403,
    )
    .await?;
    assert_eq!(clean_resp["code"], DENY);
    let inst: Value = serde_json::from_str(clean_resp["instance"].as_str().ok_or("instance")?)?;
    assert_eq!(inst["restrictedNoSigner"], true);
    assert_eq!(inst["draftPath"], format!("/edo/envelopes/{ENV}"));

    // Z152: with two enrolled certificates, omitting certThumbprint fails closed (no silent default).
    let (_, ambig_cert) = send_post(
        Request::post(format!("{root}/prepare-sign"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-ambig-cert-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7"),
        &json!({}),
        403,
    )
    .await?;
    assert_eq!(ambig_cert["code"], DENY);

    // Server-side binding verification on prepare-sign: mismatched recipient, mandateVersion, or amount -> 422.
    let binding_v1 = json!({
        "documentRevision": "rev-1",
        "recipient": "party",
        "title": "UPD_BUYER_TITLE",
        "mandateVersion": "doc_01J00000000000000000000323",
        "amount": {"minor": "10001", "currency": "USD"}
    });
    for (label, field, bad_value) in [
        ("recipient", "recipient", json!("party_wrong")),
        ("mandate", "mandateVersion", json!("mchd-wrong-v9")),
        (
            "amount",
            "amount",
            json!({"minor": "99999", "currency": "USD"}),
        ),
    ] {
        let mut bad_binding = binding_v1.clone();
        bad_binding[field] = bad_value;
        let (_, bad_resp) = send_post(
            Request::post(format!("{root}/prepare-sign"))
                .header("authorization", "Bearer signer-p7")
                .header("idempotency-key", format!("ukep-bad-binding-{label}"))
                .header("origin", ORIGIN)
                .header("x-signing-device", key(&cert2))
                .header("x-human-actor-proof", "signer-p7"),
            &json!({"binding": bad_binding, "certThumbprint": CERT2_THUMB}),
            422,
        )
        .await?;
        assert_eq!(bad_resp["code"], "aifina.edo.invalid");
    }
    assert_eq!(count_effects().await?, (0, 0));

    let assert_verified_context = |ctx_val: &Value| {
        assert_eq!(ctx_val["envelopeId"], ENV);
        assert_eq!(ctx_val["signedOriginalRef"], expected_original_ref);
        assert_eq!(ctx_val["payloadStreebog256"], DIGEST);
        assert_eq!(
            ctx_val["amount"],
            json!({"minor": "10001", "currency": "USD"})
        );
        assert_eq!(ctx_val["orgId"], f.org.as_str());
        assert_eq!(ctx_val["principalInn"], "7700000001");
        assert_eq!(ctx_val["recipient"], "party");
        assert_eq!(ctx_val["actorId"], session.actor_id.as_str());
        assert_eq!(ctx_val["certThumbprint"], CERT2_THUMB);
        assert_eq!(ctx_val["requiresMandate"], true);
        assert_eq!(ctx_val["mandateId"], "doc_01J00000000000000000000323");
        assert_eq!(ctx_val["mandateGuid"], "mandate");
        assert_eq!(ctx_val["authorityCode"], "DOC");
        assert_eq!(ctx_val["authorityName"], "Document");
        assert_eq!(ctx_val["binding"], binding_v1);
    };

    // Prepare intent with 2nd certificate (CERT2_THUMB) and server-verified binding.
    let (_, prep_v1) = send_post(
        Request::post(format!("{root}/prepare-sign"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-prepare-v1-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7"),
        &json!({"binding": binding_v1, "certThumbprint": CERT2_THUMB}),
        200,
    )
    .await?;
    let intent_v1 = prep_v1["data"]["signingIntent"]
        .as_str()
        .ok_or("signingIntent")?;
    let challenge_v1 = &prep_v1["data"]["challenge"];
    assert_verified_context(&prep_v1["data"]["signingContext"]);
    assert_eq!(count_effects().await?, (0, 0));

    // Z152: local event alone is insufficient; before server commit, signatures view is empty and receipt is 404.
    let pre_sigs = send_get(
        Request::get(format!("/api/v1/edo/signatures?envelopeId={ENV}"))
            .header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    assert_eq!(pre_sigs["data"].as_array().map(Vec::len), Some(0));
    send_get(
        Request::get("/api/v1/actions/ukep-submit-ok-0001/result")
            .header("authorization", "Bearer signer-p7"),
        404,
    )
    .await?;

    let sign_for = |intent: &str, challenge: &Value| -> Result<(Value, String, Value), Error> {
        let sig = json!({
            "cmsBytes": [98, 101, 115],
            "certThumbprintStribog": CERT2_THUMB,
            "signedAtEpochSeconds": now
        });
        let appr = URL_SAFE_NO_PAD.encode(
            cert2
                .sign(&canonicalize_jcs_bytes(
                    &json!({"intent": intent, "signature": sig}),
                )?)
                .to_bytes(),
        );
        let body = json!({
            "challenge": challenge,
            "signature": sig,
            "binding": binding_v1,
            "certThumbprint": CERT2_THUMB
        });
        Ok((sig, appr, body))
    };
    let (_, approval_v1, submit_body_v1) = sign_for(intent_v1, challenge_v1)?;

    // Z151-1: Revoke MChD 003 mandate right before submit -> 403, 0 confirmed signatures, 0 deliveries.
    services.select("revoked");
    let (_, revoked_resp) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-revoked-mchd-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v1)
            .header("x-signing-approval", &approval_v1),
        &submit_body_v1,
        403,
    )
    .await?;
    assert_eq!(revoked_resp["code"], DENY);
    assert_eq!(count_effects().await?, (0, 0));
    services.select("");

    // Reusing the pre-revocation intent_v1 after restoring authority MUST fail closed (requires fresh prepare-sign).
    let (_, stale_after_revoke) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-stale-v1-after-revoke")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v1)
            .header("x-signing-approval", &approval_v1),
        &submit_body_v1,
        403,
    )
    .await?;
    assert_eq!(stale_after_revoke["code"], DENY);
    assert_eq!(count_effects().await?, (0, 0));

    // Issue fresh prepare-sign (v1b) for device-refusal, binding-drift, and real storage-replacement checks.
    let (_, prep_v1b) = send_post(
        Request::post(format!("{root}/prepare-sign"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-prepare-v1b-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7"),
        &json!({"binding": binding_v1, "certThumbprint": CERT2_THUMB}),
        200,
    )
    .await?;
    let intent_v1b = prep_v1b["data"]["signingIntent"]
        .as_str()
        .ok_or("signingIntent v1b")?;
    let challenge_v1b = &prep_v1b["data"]["challenge"];
    let (_, approval_v1b, submit_body_v1b) = sign_for(intent_v1b, challenge_v1b)?;

    // Z151-2: Refuse in signer device (missing X-Signing-Approval) -> 403, 0 effects.
    let (_, refused_resp) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-refused-device-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v1b),
        &submit_body_v1b,
        403,
    )
    .await?;
    assert_eq!(refused_resp["code"], DENY);
    assert_eq!(count_effects().await?, (0, 0));

    // Z151-3a: Client binding drift -> 403, 0 effects.
    let mut drifted_body = submit_body_v1b.clone();
    drifted_body["binding"]["documentRevision"] = json!("rev-2");
    let (_, drift_resp) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-drifted-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v1b)
            .header("x-signing-approval", &approval_v1b),
        &drifted_body,
        403,
    )
    .await?;
    assert_eq!(drift_resp["code"], DENY);
    assert_eq!(count_effects().await?, (0, 0));

    // Z151-3b: Real document replacement in CAS / doc_edo_artifact between prepare-sign and submit-signature -> 409, 0 effects.
    let replaced_blob = cas
        .put_immutable_blob(
            &f.org,
            b"replaced-original-payload-v2\r\n",
            "application/octet-stream",
            "replaced-title",
        )
        .await?
        .blob_ref;
    let replaced_refs_jcs = aifina_core::canonicalize_jcs_string(&[replaced_blob])?;
    {
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE doc_edo_artifact SET custody_refs_jcs=?3 WHERE org_id=?1 AND id=?2",
            (f.org.as_str(), ENV, replaced_refs_jcs.as_str()),
        )?;
        tx.commit()?;
    }
    let (_, storage_tamper_resp) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-storage-tamper-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v1b)
            .header("x-signing-approval", &approval_v1b),
        &submit_body_v1b,
        409,
    )
    .await?;
    assert_eq!(storage_tamper_resp["code"], "aifina.edo.conflict");
    assert_eq!(count_effects().await?, (0, 0));

    // Restore original artifact in DB; stale intent_v1b MUST STILL be rejected (403) until fresh prepare-sign.
    {
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "UPDATE doc_edo_artifact SET custody_refs_jcs=?3 WHERE org_id=?1 AND id=?2",
            (f.org.as_str(), ENV, custody_refs_jcs.as_str()),
        )?;
        tx.commit()?;
    }
    let (_, stale_after_tamper) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-stale-v1b-after-tamper")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v1b)
            .header("x-signing-approval", &approval_v1b),
        &submit_body_v1b,
        403,
    )
    .await?;
    assert_eq!(stale_after_tamper["code"], DENY);
    assert_eq!(count_effects().await?, (0, 0));

    // Z151-4: Expired request before submit -> 403, 0 effects.
    f.state.set_clock_override_epoch_secs(Some(now + 65));
    let (_, expired_resp) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-expired-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v1b)
            .header("x-signing-approval", &approval_v1b),
        &submit_body_v1b,
        403,
    )
    .await?;
    assert_eq!(expired_resp["code"], DENY);
    assert_eq!(count_effects().await?, (0, 0));
    f.state.set_clock_override_epoch_secs(None);

    // Z151-5: Revoked RBAC role (viewer lacks edo.document.sign_ukep) -> 403, 0 effects.
    send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer viewer-p7")
            .header("idempotency-key", "ukep-submit-viewer-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "viewer-p7")
            .header("x-signing-intent", intent_v1b)
            .header("x-signing-approval", &approval_v1b),
        &submit_body_v1b,
        403,
    )
    .await?;
    assert_eq!(count_effects().await?, (0, 0));

    // Z151-6: After re-granting active authority and restoring original artifact, fresh prepare-sign (v2)
    // shows full server-verified context (document, amount, org, recipient, signer, mandate), then submit succeeds once.
    let (_, prep_v2) = send_post(
        Request::post(format!("{root}/prepare-sign"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-prepare-v2-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7"),
        &json!({"binding": binding_v1, "certThumbprint": CERT2_THUMB}),
        200,
    )
    .await?;
    let intent_v2 = prep_v2["data"]["signingIntent"]
        .as_str()
        .ok_or("signingIntent v2")?;
    let challenge_v2 = &prep_v2["data"]["challenge"];
    assert_ne!(
        challenge_v2["challengeId"], challenge_v1["challengeId"],
        "fresh prepare-sign must issue a new challengeId"
    );
    assert_verified_context(&prep_v2["data"]["signingContext"]);
    let (_, approval_v2, submit_body_v2) = sign_for(intent_v2, challenge_v2)?;

    let submit_key = "ukep-submit-ok-0001";
    let (ok_headers, ok_resp) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", submit_key)
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v2)
            .header("x-signing-approval", &approval_v2),
        &submit_body_v2,
        200,
    )
    .await?;
    assert_eq!(
        ok_headers
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("false")
    );
    assert_eq!(ok_resp["data"]["status"], "CADES_X_LONG_TYPE1");
    assert_eq!(ok_resp["data"]["signedOriginalRef"], expected_original_ref);
    assert_eq!(ok_resp["data"]["payloadStreebog256"], DIGEST);
    assert_eq!(ok_resp["data"]["certThumbprint"], CERT2_THUMB);
    assert_eq!(
        ok_resp["data"]["mandateId"],
        "doc_01J00000000000000000000323"
    );
    assert_eq!(count_effects().await?, (1, 0));

    // Z152: Lose response and expire the signing challenge (+120s).
    // Read receipt separately via GET /api/v1/actions/{attemptKey}/result and GET /api/v1/edo/signatures without re-signing.
    f.state.set_clock_override_epoch_secs(Some(now + 120));
    let recovery_started = Instant::now();
    let receipt_resp = send_get(
        Request::get(format!("/api/v1/actions/{submit_key}/result"))
            .header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    let recovery_secs = recovery_started.elapsed().as_secs_f64();
    eprintln!("B61B_RECEIPT_RECOVERY_SECS={recovery_secs:.6}");
    assert_eq!(receipt_resp["result"], "accepted");
    assert_eq!(receipt_resp["effects"], 1);
    assert_eq!(receipt_resp["objectId"], ENV);
    assert_eq!(receipt_resp["policyEpoch"], 7);
    assert_eq!(receipt_resp["signatureStatus"], "CADES_X_LONG_TYPE1");
    assert_eq!(receipt_resp["signedOriginalRef"], expected_original_ref);
    assert_eq!(receipt_resp["payloadStreebog256"], DIGEST);
    assert_eq!(receipt_resp["certThumbprint"], CERT2_THUMB);
    assert_eq!(receipt_resp["mandateId"], "doc_01J00000000000000000000323");
    assert_eq!(receipt_resp["retryAllowed"], false);
    assert!(receipt_resp["receiptId"].as_str().is_some());

    let sigs_resp = send_get(
        Request::get(format!("/api/v1/edo/signatures?envelopeId={ENV}"))
            .header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    let sig_rows = sigs_resp["data"].as_array().ok_or("signatures array")?;
    assert_eq!(sig_rows.len(), 1);
    assert_eq!(sig_rows[0]["envelope_id"], ENV);
    assert_eq!(sig_rows[0]["cades_level"], "CADES_X_LONG_TYPE1");
    assert_eq!(sig_rows[0]["payload_streebog256"], DIGEST);
    assert_eq!(sig_rows[0]["mchd_id"], "doc_01J00000000000000000000323");
    assert!(
        sig_rows[0]["signed_original_refs_jcs"]
            .as_str()
            .unwrap_or_default()
            .contains(&expected_original_ref)
    );
    assert!(
        sig_rows[0]["inspection_jcs"]
            .as_str()
            .unwrap_or_default()
            .contains(CERT2_THUMB)
    );

    // Same Idempotency-Key replay after expiry returns cached 200 without duplicating effects.
    let (replay_headers, replay_resp) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", submit_key)
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v2)
            .header("x-signing-approval", &approval_v2),
        &submit_body_v2,
        200,
    )
    .await?;
    assert_eq!(
        replay_headers
            .get("x-idempotency-replayed")
            .and_then(|v| v.to_str().ok()),
        Some("true")
    );
    assert_eq!(replay_resp["data"]["status"], "CADES_X_LONG_TYPE1");

    // New Idempotency-Key with expired challenge MUST NOT start new work (403), effects remain 1.
    let (_, new_key_expired) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-submit-after-expiry-new-key")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7")
            .header("x-signing-intent", intent_v2)
            .header("x-signing-approval", &approval_v2),
        &submit_body_v2,
        403,
    )
    .await?;
    assert_eq!(new_key_expired["code"], DENY);
    assert_eq!(count_effects().await?, (1, 0));
    f.state.set_clock_override_epoch_secs(None);

    // Z155-1: Unfinished / unknown_outcome attempt requires reconciliation (effects=0, retryAllowed=false).
    let unknown_key = "ukep-unknown-attempt-001";
    let http_cmd_key = "POST /api/v1/edo/envelopes/{envId}/submit-signature";
    let amb_claim = f.state.idempotency.claim_lease(
        f.org.as_str(),
        http_cmd_key,
        unknown_key,
        "fp-unknown-001",
        now,
        30,
    )?;
    f.state.idempotency.begin_commit_cas(
        f.org.as_str(),
        http_cmd_key,
        unknown_key,
        &amb_claim.lease_token,
    )?;
    f.state.idempotency.mark_ambiguous(
        f.org.as_str(),
        http_cmd_key,
        unknown_key,
        &amb_claim.lease_token,
    );
    f.state.action_attempts.record_pending(ActionAttemptRecord {
        org_id: f.org.to_string(),
        command_key: aifina_store_sqlite::engines::ukep::SUBMIT.into(),
        idempotency_command_key: http_cmd_key.into(),
        attempt_key: unknown_key.into(),
        actor_id: session.actor_id.to_string(),
        actor_kind: ActorKind::Human,
        role_id: session.active_role_id.clone(),
        session_id: session.session_id.to_string(),
        policy_epoch: 7,
        intent_digest: "sha256:0000000000000000000000000000000000000000000000000000000000000000"
            .into(),
        receipt_id: None,
        object_id: Some(ENV.into()),
        client_version: "1.0".into(),
        response_jcs: None,
    });
    let unknown_resp = send_get(
        Request::get(format!("/api/v1/actions/{unknown_key}/result"))
            .header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    assert_eq!(unknown_resp["result"], "unknown_outcome");
    assert_eq!(unknown_resp["effects"], 0);
    assert!(unknown_resp["receiptId"].is_null());
    assert_eq!(unknown_resp["retryAllowed"], false);

    // Z155-2: Compatible older client (0.9) reads prior result & signatures, but cannot write (426).
    let compat_read = send_get(
        Request::get(format!("/api/v1/actions/{submit_key}/result"))
            .header("authorization", "Bearer signer-p7")
            .header("x-aifina-client-version", "0.9"),
        200,
    )
    .await?;
    assert_eq!(compat_read["result"], "accepted");
    assert_eq!(compat_read["effects"], 1);
    assert_eq!(compat_read["compatibility"]["mode"], "old_client_new_core");
    assert_eq!(compat_read["compatibility"]["writeAllowed"], false);
    assert_eq!(compat_read["compatibility"]["readAllowed"], true);

    let compat_sigs = send_get(
        Request::get(format!("/api/v1/edo/signatures?envelopeId={ENV}"))
            .header("authorization", "Bearer signer-p7")
            .header("x-aifina-client-version", "0.9"),
        200,
    )
    .await?;
    assert_eq!(compat_sigs["data"].as_array().map(Vec::len), Some(1));

    let (_, compat_write) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("x-aifina-client-version", "0.9")
            .header("idempotency-key", "ukep-old-client-write-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7"),
        &submit_body_v2,
        426,
    )
    .await?;
    assert_eq!(compat_write["code"], INCOMPAT);

    // Z155-3: Switch to Org B -> zero cross-org leakage (404 on receipt, empty signatures), return to Org A -> 200.
    send_get(
        Request::get(format!("/api/v1/actions/{submit_key}/result"))
            .header("authorization", "Bearer org-b-p7"),
        404,
    )
    .await?;
    let org_b_sigs = send_get(
        Request::get(format!("/api/v1/edo/signatures?envelopeId={ENV}"))
            .header("authorization", "Bearer org-b-p7"),
        200,
    )
    .await?;
    assert_eq!(org_b_sigs["data"].as_array().map(Vec::len), Some(0));

    let returned_a = send_get(
        Request::get(format!("/api/v1/actions/{submit_key}/result"))
            .header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    assert_eq!(returned_a["effects"], 1);

    // Policy epoch bump (p7 -> p8) withholds prior receipt details (403).
    f.state.set_policy_epoch(&f.org, 8);
    let revoked_epoch_read = send_get(
        Request::get(format!("/api/v1/actions/{submit_key}/result"))
            .header("authorization", "Bearer signer-p8"),
        403,
    )
    .await?;
    assert_eq!(revoked_epoch_read["code"], "aifina.auth.permission_revoked");
    f.state.set_policy_epoch(&f.org, 7);

    // Z155-4: Incompatible client (0.1) cannot write or read (426 with supported entry hint).
    let (_, incompat_write) = send_post(
        Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer-p7")
            .header("x-aifina-client-version", "0.1")
            .header("idempotency-key", "ukep-incompat-write-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7"),
        &submit_body_v2,
        426,
    )
    .await?;
    assert_eq!(incompat_write["code"], INCOMPAT);
    assert!(
        incompat_write["hint"]
            .as_str()
            .unwrap_or_default()
            .contains("supported client entry")
    );
    let incompat_read = send_get(
        Request::get(format!("/api/v1/actions/{submit_key}/result"))
            .header("authorization", "Bearer signer-p7")
            .header("x-aifina-client-version", "0.1"),
        426,
    )
    .await?;
    assert_eq!(incompat_read["code"], INCOMPAT);

    // Rollback check: disable creating new prepare-sign intents (503) while keeping receipt & signed original reads open (200).
    f.state.ukep_prepare_disabled.store(true, Ordering::Release);
    let (_, rollback_prepare) = send_post(
        Request::post(format!("{root}/prepare-sign"))
            .header("authorization", "Bearer signer-p7")
            .header("idempotency-key", "ukep-prepare-rollback-001")
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer-p7"),
        &json!({"binding": binding_v1, "certThumbprint": CERT2_THUMB}),
        503,
    )
    .await?;
    assert_eq!(rollback_prepare["code"], "aifina.edo.prepare_disabled");

    let rollback_receipt = send_get(
        Request::get(format!("/api/v1/actions/{submit_key}/result"))
            .header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    assert_eq!(rollback_receipt["result"], "accepted");
    assert_eq!(rollback_receipt["effects"], 1);

    let rollback_sigs = send_get(
        Request::get(format!("/api/v1/edo/signatures?envelopeId={ENV}"))
            .header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    assert_eq!(rollback_sigs["data"].as_array().map(Vec::len), Some(1));

    send_get(
        Request::get("/api/v1/edo/mchd").header("authorization", "Bearer signer-p7"),
        200,
    )
    .await?;
    f.state
        .ukep_prepare_disabled
        .store(false, Ordering::Release);

    // Final invariant: exactly 1 confirmed signature, 0 deliveries.
    assert_eq!(count_effects().await?, (1, 0));
    Ok(())
}
