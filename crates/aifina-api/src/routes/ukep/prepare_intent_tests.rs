//! Integration tests for signing intent binding, revision drift, clean browser
//! fallback, and expired-challenge idempotent recovery (B61a: Z151, Z152).
use super::*;
use crate::routes::ukep::device::Devices;
use aifina_store_sqlite::{engines::ukep::Runtime, local_vault_cas_adapter::LocalVaultCasAdapter};
use std::time::Instant;

#[tokio::test]
async fn prepare_intent_binds_revision_amount_and_supports_clean_browser_and_recovery_z151_z152()
-> Result<(), Error> {
    use aifina_testkit::signature_claims_scenario::{DIGEST, ORIGINAL, Services, VAULT};

    const ORIGIN: &str = "https://sign.test";
    const DENY: &str = "aifina.authz.access_denied";

    let mut f = setup_schema(true, true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let now = jiff::Timestamp::now().as_second();
    let cert1 = SigningKey::from_bytes(&[41; 32]);
    let cert2 = SigningKey::from_bytes(&[42; 32]);
    let key = |k: &SigningKey| URL_SAFE_NO_PAD.encode(k.verifying_key().as_bytes());
    let enrollment = |k: &SigningKey| json!({"origin": ORIGIN, "actorId": session.actor_id, "orgId": f.org, "deviceKey": key(k)});
    let issuer = SigningKey::from_bytes(&[19; 32]);
    let devices = Devices::new(
        issuer.clone(),
        serde_json::from_value(json!([enrollment(&cert1), enrollment(&cert2)]))?,
    )?;
    let config = json!({
        "signers": [{
            "actorId": session.actor_id,
            "orgId": f.org,
            "principalInn": "7700000001",
            "certThumbprint": "ab".repeat(32),
            "vaultId": VAULT,
            "requiresMandate": false
        }],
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
    .with_provider(services);

    f.state.register_human_actor_proof(HumanActorProof {
        actor_user_id: session.actor_id.clone(),
        session_id: session.session_id.clone(),
        proof_token: "signer".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 300,
    });
    f.state.authz.register_verified_mfa(
        "signer",
        aifina_authz::TrustedMfaEvidence {
            actor_user_id: session.actor_id.clone(),
            session_id: session.session_id.clone(),
            factor_kind: "webauthn_passkey".into(),
            verified: true,
            issued_at_epoch_seconds: now,
            payment_scope: None,
            bound_operation: Some("edo.document.sign_ukep".into()),
            bound_amount_minor: None,
            bound_account: None,
        },
    );
    f.state.register_bearer_session("signer", session.clone());

    let cas = Arc::new(LocalVaultCasAdapter::new(
        f._dir.path().join("cas"),
        Zeroizing::new([3; 32]),
    )?);
    let blob = cas
        .put_immutable_blob(
            &f.org,
            ORIGINAL,
            "application/octet-stream",
            "original-title",
        )
        .await?
        .blob_ref;
    let id = aifina_core::DocumentId::generate();
    {
        let tx = f.host.begin_immediate_write().await?;
        tx.conn()?.execute(
            "INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES(?1,?2,?2,?3,X'01',1)",
            (f.org.as_str(), VAULT, "aa".repeat(32)),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,counterparty_participant_id,message_id,entity_id) VALUES(?1,?2,'DIADOC','box','party_supplier','message','entity')",
            (f.org.as_str(), id.as_str()),
        )?;
        tx.conn()?.execute(
            "INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES(?1,?2,'IN_RECEIVED_RAW',?3)",
            (f.org.as_str(), id.as_str(), aifina_core::canonicalize_jcs_string(&[blob])?),
        )?;
        tx.commit()?;
    }

    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.signing_devices = Some(devices);
    state.ukep = Some(Arc::new(runtime));
    state.custody = cas;
    f.app = build_router(f.state.clone());

    let root = format!("/api/v1/edo/envelopes/{id}");
    let send = async |req: axum::http::request::Builder,
                      body: &Value,
                      expected_status: u16|
           -> Result<Value, Error> {
        let req = req
            .header("content-type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(body)?))?;
        let resp = f.app.clone().oneshot(req).await?;
        let status = resp.status().as_u16();
        let raw = resp.into_body().collect().await?.to_bytes();
        let parsed: Value = serde_json::from_slice(&raw)?;
        assert_eq!(status, expected_status, "{parsed}");
        Ok(parsed)
    };

    // Z152: clean browser without signing device returns restrictedNoSigner + draftPath.
    let no_device_req = Request::post(format!("{root}/prepare-sign"))
        .header("authorization", "Bearer signer")
        .header("idempotency-key", "b61a-clean-browser-01")
        .header("origin", ORIGIN)
        .header("x-human-actor-proof", "signer");
    let no_dev_resp = send(no_device_req, &json!({}), 403).await?;
    assert_eq!(no_dev_resp["code"], DENY);
    let inst: Value = serde_json::from_str(no_dev_resp["instance"].as_str().ok_or("instance")?)?;
    assert_eq!(inst["restrictedNoSigner"], true);
    assert_eq!(inst["draftPath"], format!("/edo/envelopes/{id}"));

    // Reject numeric (float) money in binding (L0 law).
    let float_binding = json!({
        "binding": {
            "documentRevision": "rev-1",
            "recipient": "party_supplier",
            "title": "UPD_BUYER_TITLE",
            "mandateVersion": "mchd-v1",
            "amount": {"minor": 125000, "currency": "RUB"}
        }
    });
    let float_req = Request::post(format!("{root}/prepare-sign"))
        .header("authorization", "Bearer signer")
        .header("idempotency-key", "b61a-float-money-01")
        .header("origin", ORIGIN)
        .header("x-signing-device", key(&cert2))
        .header("x-human-actor-proof", "signer");
    let float_resp = send(float_req, &float_binding, 422).await?;
    assert_eq!(float_resp["code"], "aifina.validation.invalid_payload");

    // Z151 + Z152: prepare with second certificate (cert2) and explicit binding.
    let binding_v1 = json!({
        "documentRevision": "rev-1",
        "recipient": "party_supplier",
        "title": "UPD_BUYER_TITLE",
        "mandateVersion": "mchd-v1",
        "amount": {"minor": "125000", "currency": "RUB"}
    });
    let prepare_req = Request::post(format!("{root}/prepare-sign"))
        .header("authorization", "Bearer signer")
        .header("idempotency-key", "b61a-prepare-v1-0001")
        .header("origin", ORIGIN)
        .header("x-signing-device", key(&cert2))
        .header("x-human-actor-proof", "signer");
    let prep_resp = send(prepare_req, &json!({"binding": binding_v1}), 200).await?;
    let prep_data = &prep_resp["data"];
    assert_eq!(prep_data["signingContext"]["orgId"], f.org.as_str());
    assert_eq!(prep_data["signingContext"]["binding"], binding_v1);
    let intent = prep_data["signingIntent"].as_str().ok_or("signingIntent")?;
    let challenge = &prep_data["challenge"];

    // Preparing MUST NOT create a confirmed signature.
    {
        let tx = f.host.begin_immediate_write().await?;
        let count: i64 = tx.conn()?.query_row(
            "SELECT count(*) FROM doc_ukep_signature WHERE org_id=?1 AND envelope_id=?2",
            (f.org.as_str(), id.as_str()),
            |r| r.get(0),
        )?;
        assert_eq!(count, 0);
        tx.commit()?;
    }

    // Z151: altered documentRevision / amount / mandateVersion / recipient MUST fail closed (403).
    let signature = json!({
        "cmsBytes": [98, 101, 115],
        "certThumbprintStribog": "ab".repeat(32),
        "signedAtEpochSeconds": now
    });
    let approval = URL_SAFE_NO_PAD.encode(
        cert2
            .sign(&canonicalize_jcs_bytes(
                &json!({"intent": intent, "signature": signature}),
            )?)
            .to_bytes(),
    );
    for (label, field, value) in [
        ("rev", "documentRevision", json!("rev-2")),
        (
            "amt",
            "amount",
            json!({"minor": "125001", "currency": "RUB"}),
        ),
        ("mchd", "mandateVersion", json!("mchd-v2")),
        ("rcpt", "recipient", json!("party_other")),
    ] {
        let mut drifted = binding_v1.clone();
        drifted[field] = value;
        let submit_req = Request::post(format!("{root}/submit-signature"))
            .header("authorization", "Bearer signer")
            .header("idempotency-key", format!("b61a-drift-{label}-0001"))
            .header("origin", ORIGIN)
            .header("x-signing-device", key(&cert2))
            .header("x-human-actor-proof", "signer")
            .header("x-signing-intent", intent)
            .header("x-signing-approval", &approval);
        let resp = send(
            submit_req,
            &json!({"challenge": challenge, "signature": signature, "binding": drifted}),
            403,
        )
        .await?;
        assert_eq!(resp["code"], DENY);
    }

    // Valid submit with matching binding and cert2 -> 1 verified signature.
    let valid_body = json!({"challenge": challenge, "signature": signature, "binding": binding_v1});
    let submit_ok = Request::post(format!("{root}/submit-signature"))
        .header("authorization", "Bearer signer")
        .header("idempotency-key", "b61a-submit-ok-0001")
        .header("origin", ORIGIN)
        .header("x-signing-device", key(&cert2))
        .header("x-human-actor-proof", "signer")
        .header("x-signing-intent", intent)
        .header("x-signing-approval", &approval);
    let ok_resp = send(submit_ok, &valid_body, 200).await?;
    assert_eq!(ok_resp["data"]["status"], "CADES_X_LONG_TYPE1");

    // Z152: expire challenge clock, then recover outcome by same Idempotency-Key.
    f.state.set_clock_override_epoch_secs(Some(now + 120));
    let started = Instant::now();
    let replay_req = Request::post(format!("{root}/submit-signature"))
        .header("authorization", "Bearer signer")
        .header("idempotency-key", "b61a-submit-ok-0001")
        .header("origin", ORIGIN)
        .header("x-signing-device", key(&cert2))
        .header("x-human-actor-proof", "signer")
        .header("x-signing-intent", intent)
        .header("x-signing-approval", &approval);
    let replay_resp = send(replay_req, &valid_body, 200).await?;
    let elapsed = started.elapsed().as_secs_f64();
    eprintln!("B61A_RECOVERY_SECS={elapsed:.6}");
    assert_eq!(replay_resp["data"]["status"], "CADES_X_LONG_TYPE1");
    f.state.set_clock_override_epoch_secs(None);

    let tx = f.host.begin_immediate_write().await?;
    let row: (i64, String) = tx.conn()?.query_row(
        "SELECT count(*), lower(hex(payload_streebog256)) FROM doc_ukep_signature WHERE org_id=?1 AND envelope_id=?2 GROUP BY payload_streebog256",
        (f.org.as_str(), id.as_str()),
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    assert_eq!(row, (1, DIGEST.into()));
    tx.commit()?;
    Ok(())
}
