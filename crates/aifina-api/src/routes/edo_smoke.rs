//! Exercise both operator feeds against the same encrypted standalone writer and CAS.
use super::*;
use aifina_core::ProblemDetails;
use aifina_store_sqlite::engines::edo_sync_worker::EdoRuntime;
use aifina_store_sqlite::{
    edo_repo::SqliteEdoStore, local_vault_cas_adapter::LocalVaultCasAdapter,
};
use std::sync::Mutex;

#[derive(Default)]
struct Operator(Mutex<Vec<EgressRequest>>);
impl EgressPort for Operator {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        r: &'a EgressRequest,
    ) -> BoxFuture<'a, Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            self.0.lock().expect("requests").push(r.clone());
            let url = reqwest::Url::parse(&r.target_uri).expect("url");
            let mut headers = std::collections::BTreeMap::new();
            let (status_code,body)=match url.path(){
                "/service/"=>{
                    let req:Value=serde_json::from_slice(r.body_bytes.as_deref().expect("body")).expect("RPC");
                    assert_eq!(req["params"]["Фильтр"]["НашаОрганизация"]["СвЮЛ"]["ИНН"],"7701234567");
                    (200,json!({"id":"changes","result":{"ДатаВремяПо":"01.01.2027 00.02.00","Документ":[{"Идентификатор":"message","Контрагент":{"СвЮЛ":{"ИНН":"123"}},"Событие":[{"Идентификатор":"change","ДатаВремя":"01.01.2027 00.00.00","Вложение":[{"Идентификатор":"title","Файл":{"Ссылка":"/attachment"}}]}]}],"Навигация":{"ЕстьЕще":"Нет"}}}).to_string().into_bytes())
                }
                "/V8/GetNewEvents"=>(200,json!({"Events":(["bad","good"].map(|id|json!({"IndexKey":id,"EventId":id,"Message":{"MessageId":"message","FromBoxId":"sender","Entities":[{"EntityId":id}]}})))}).to_string().into_bytes()),
                "/V4/GetEntityContent" if url.query_pairs().any(|(k,v)|k=="entityId" && v=="bad")=>{headers.insert("X-Diadoc-ErrorCode".into(),"Quarantine".into());(410,vec![])},
                "/V4/GetEntityContent"|"/attachment"=>(200,b"<Title/>".to_vec()),
                "/V4/PostMessagePatch"=>(200,br#"{"MessageId":"message","Entities":[{"EntityId":"reply"}]}"#.to_vec()),
                _=>return Err(ProblemDetails::from_code("unexpected","unrequested operator call")),
            };
            Ok(EgressResponse {
                status_code,
                headers,
                body_bytes: body,
            })
        })
    }
}
#[tokio::test]
async fn edo_mailbox_custody_and_quarantine() -> Result<(), Error> {
    let mut f = setup().await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    f.state.register_bearer_session("operator", session);
    let initial = json!({"dateTimeFromUtc":"2026-01-01T00:00:00Z","lastDocumentId":"","lastEventId":"","ourOrg":{"inn":"7701234567","kpp":"770101001","branchCode":""}});
    let gateway = Arc::new(Operator::default());
    let mut validator = aifina_xml_xsd::Libxml2XsdValidator::new();
    validator.register_schema("ON_UNIVSOOB_1_997_00_05_01_01",r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="УниверсальноеСообщение" type="xs:anyType"/></xs:schema>"#.as_bytes().to_vec());
    let boxes=[("SABY",initial.clone()),("DIADOC",json!({"afterIndexKey":""}))].map(|(op,c)|json!({"orgId":f.org,"mailbox":{"boxId":"box","operatorCode":op},"endpoint":"https://operator.test","pin":"11".repeat(32),"initialCursor":c.to_string()}));
    let runtime = EdoRuntime {
        mailboxes: serde_json::from_value(json!(boxes))?,
        egress: gateway.clone(),
        validator: Arc::new(validator),
    };
    let store = Arc::new(SqliteEdoStore(f.host.clone(), f.store.1.clone()));
    let root = f._dir.path().join("custody");
    let cas = Arc::new(LocalVaultCasAdapter::new(&root, Zeroizing::new([2; 32]))?);
    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.edo = Some(Arc::new((runtime, store)));
    state.custody = cas.clone();
    f.app = build_router(f.state.clone());
    let run = async |op: &str, key: &str| -> Result<(), Error> {
        let (s, b) = call_with_key(
            &f.app,
            "/api/v1/edo/sync/trigger",
            Some(&json!({"boxId":"box","operatorCode":op})),
            "",
            key,
        )
        .await?;
        assert_eq!(s, 202, "{}", String::from_utf8_lossy(&b));
        Ok(())
    };
    run("SABY", "saby-changes-page-001").await?;
    wait_for(
        &f.host,
        "SELECT count(*) FROM doc_edo_delivery WHERE state='DONE'",
    )
    .await?;
    let read = async |sql: &'static str| {
        f.host
            .with_reader(move |db| {
                Ok(db
                    .query_row(sql, [], |r| r.get::<_, String>(0))
                    .expect("stored value"))
            })
            .await
    };
    let cursor = "SELECT cursor_token FROM doc_edo_sync_cursor WHERE operator_code='SABY'";
    let saved = read(cursor).await?;
    let mut expected = initial;
    expected["dateTimeFromUtc"] = json!("2027-01-01T00:01:00Z");
    expected["lastDocumentId"] = json!("message");
    expected["lastEventId"] = json!("change");
    assert_eq!(saved.as_bytes(), canonicalize_jcs_bytes(&expected)?);
    run("DIADOC", "diadoc-changes-page-001").await?;
    wait_for(&f.host,"SELECT count(*) FROM doc_edo_sync_cursor WHERE cursor_token='{\"afterIndexKey\":\"good\"}'").await?;
    let (s, b) = call(&f.app, "/api/v1/edo/envelopes", None, "").await?;
    assert_eq!(s, 200);
    let data: Value = serde_json::from_slice(&b)?;
    let rows = data["data"].as_array().ok_or("projection")?;
    assert_eq!(rows.len(), 3);
    let good = rows
        .iter()
        .find(|r| r["entity_id"] == "good")
        .ok_or("good")?;
    assert_eq!(
        rows.iter().find(|r| r["entity_id"] == "bad").ok_or("bad")?["edo_state"],
        "QUARANTINED_BY_OPERATOR"
    );
    for r in rows.iter().filter(|r| r["entity_id"] != "bad") {
        let blob = CustodyBlobRef(r["custodyRefs"][0].as_str().ok_or("blob")?.into());
        assert_eq!(
            cas.get_blob_stream(&f.org, &blob, None, None).await?,
            b"<Title/>"
        );
    }
    let path = format!(
        "/api/v1/edo/envelopes/{}/universal-message",
        good["id"].as_str().ok_or("id")?
    );
    let (s, b) = call_with_key(
        &f.app,
        &path,
        Some(&json!({"code":"US4002_INFO"})),
        "",
        "diadoc-reply-operation",
    )
    .await?;
    assert_eq!(s, 202, "{}", String::from_utf8_lossy(&b));
    wait_for(
        &f.host,
        "SELECT count(*) FROM doc_edo_delivery WHERE delivery_key='diadoc-reply-operation' AND state='DONE'",
    )
    .await?;
    let id =
        read("SELECT id FROM doc_edo_delivery WHERE delivery_key='diadoc-reply-operation'").await?;
    assert!(
        gateway
            .0
            .lock()
            .expect("requests")
            .iter()
            .any(|r| r.target_uri.ends_with(&format!("operationId={id}")))
    );
    std::fs::rename(&root, root.with_extension("saved"))?;
    std::fs::write(&root, b"unavailable")?;
    run("SABY", "saby-changes-page-002").await?;
    let (runtime, repo) = f.state.edo.as_deref().ok_or("runtime")?;
    let err = runtime
        .deliver(
            f.local.1.get().ok_or("ctx")?,
            "saby-changes-page-002",
            repo.as_ref(),
            cas.as_ref(),
            jiff::Timestamp::now(),
        )
        .await
        .expect_err("custody failure");
    assert_eq!(err.code, "axioma.infra.storage_io");
    assert_eq!(read(cursor).await?, saved);
    Ok(())
}

#[tokio::test]
async fn ukep_http_proof_and_prepared_custody_bytes() -> Result<(), Error> {
    use crate::routes::ukep::device::Devices;
    use aifina_store_sqlite::engines::ukep::Runtime;
    use aifina_testkit::signature_claims_scenario::{DIGEST, ORIGINAL, Services, VAULT};
    const ORIGIN: &str = "https://sign.test";
    let mut f = setup_schema(true, true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let now = jiff::Timestamp::now().as_second();
    let device = SigningKey::from_bytes(&[29; 32]);
    let other = SigningKey::from_bytes(&[30; 32]);
    let key = |k: &SigningKey| URL_SAFE_NO_PAD.encode(k.verifying_key().as_bytes());
    let enrollment = |origin: &str, k: &SigningKey| json!({"origin":origin,"actorId":session.actor_id,"orgId":f.org,"deviceKey":key(k)});
    let issuer = SigningKey::from_bytes(&[17; 32]);
    let devices = Devices::new(
        issuer.clone(),
        serde_json::from_value(json!([
            enrollment(ORIGIN, &device),
            enrollment(ORIGIN, &other),
            enrollment("https://second.test", &device)
        ]))?,
    )?;
    let config = json!({"signers":[{"actorId":session.actor_id,"orgId":f.org,"principalInn":"7700000001","certThumbprint":"ab".repeat(32),"vaultId":VAULT,"requiresMandate":false}],"mandateDir":f._dir.path(),"libcadesPath":"","skziProduct":"fixture","skziVersion":"1","tsaUrl":"","cprrUrl":"https://registry.test/check","cprrPin":"12".repeat(32)});
    let services = Arc::new(Services::default());
    let runtime = Runtime::new(
        serde_json::from_value(config)?,
        issuer.clone(),
        services.clone(),
        services.clone(),
    )?
    .with_provider(services);
    for token in ["operator", "second"] {
        let mut current = session.clone();
        if token == "second" {
            current.session_id = SessionId::generate();
        }
        f.state.register_human_actor_proof(HumanActorProof {
            actor_user_id: current.actor_id.clone(),
            session_id: current.session_id.clone(),
            proof_token: token.into(),
            issued_at_epoch_seconds: now,
            max_age_seconds: 300,
        });
        f.state.authz.register_verified_mfa(
            token,
            aifina_authz::TrustedMfaEvidence {
                actor_user_id: current.actor_id.clone(),
                session_id: current.session_id.clone(),
                factor_kind: "webauthn_passkey".into(),
                verified: true,
                issued_at_epoch_seconds: now,
                payment_scope: None,
                bound_operation: Some("edo.document.sign_ukep".into()),
                bound_amount_minor: None,
                bound_account: None,
            },
        );
        f.state.register_bearer_session(token, current);
    }
    let cas = Arc::new(LocalVaultCasAdapter::new(
        f._dir.path().join("cas"),
        Zeroizing::new([2; 32]),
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
    let tx = f.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO hr_pii_vault(org_id,id,subject_id,snils_hmac_sha256_hex,statutory_archive_ciphertext,updated_at) VALUES(?1,?2,?2,?3,X'01',1)",(f.org.as_str(),VAULT,"aa".repeat(32)))?;
    tx.conn()?.execute("INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,counterparty_participant_id,message_id,entity_id) VALUES(?1,?2,'DIADOC','box','party','message','entity')",(f.org.as_str(),id.as_str()))?;
    tx.conn()?.execute("INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES(?1,?2,'IN_RECEIVED_RAW',?3)",(f.org.as_str(),id.as_str(),aifina_core::canonicalize_jcs_string(&[blob])?))?;
    tx.commit()?;
    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.signing_devices = Some(devices);
    state.ukep = Some(Arc::new(runtime));
    state.custody = cas;
    f.app = build_router(f.state.clone());
    let root = format!("/api/v1/edo/envelopes/{id}");
    let post = async |req: axum::http::request::Builder,
                      body: &Value,
                      status: u16,
                      code: &str|
           -> Result<Value, Error> {
        let req = req
            .header("content-type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(body)?))?;
        let response = f.app.clone().oneshot(req).await?;
        let actual = response.status().as_u16();
        let reply: Value =
            serde_json::from_slice(&response.into_body().collect().await?.to_bytes())?;
        assert_eq!(actual, status, "{reply}");
        if status != 200 {
            assert_eq!(reply["code"], code, "{reply}");
            assert_eq!(reply["status"], status);
            assert!(!reply.to_string().contains("synthetic-pin"));
        }
        Ok(reply["data"].clone())
    };
    let request = |action: &str, tag: &str, origin: &str, k: &SigningKey, token: &str| {
        Request::post(format!("{root}/{action}"))
            .header("authorization", format!("Bearer {token}"))
            .header("idempotency-key", format!("signing-device-{tag}"))
            .header("origin", origin)
            .header("x-signing-device", key(k))
    };
    let prepare = |origin: &str| {
        request("prepare-sign", "prepare", origin, &device, "operator")
            .header("x-human-actor-proof", "operator")
    };
    let empty = json!({});
    const DENY: &str = "aifina.authz.access_denied";
    const PROOF: &str = "aifina.auth.ai_execution_forbidden";
    post(
        request("submit-signature", "missing", ORIGIN, &device, "operator"),
        &empty,
        403,
        PROOF,
    )
    .await?;
    post(
        request("prepare-sign", "mixed", ORIGIN, &device, "second")
            .header("x-human-actor-proof", "operator"),
        &empty,
        403,
        PROOF,
    )
    .await?;
    let prepared = post(prepare(ORIGIN), &empty, 200, "").await?;
    for origin in [
        "null",
        "http://sign.test",
        "https://sign.test.evil",
        "https://sign.test/",
        "https://sign.test:444",
    ] {
        post(prepare(origin), &empty, 403, DENY).await?;
    }
    post(prepare(ORIGIN).header("origin", ORIGIN), &empty, 403, DENY).await?;
    assert_eq!(prepared["payloadB64"], "z+7k7+jx/A0K");
    let challenge = &prepared["challenge"];
    assert_eq!(challenge["ttlSeconds"], 60);
    let intent = prepared["signingIntent"].as_str().ok_or("intent")?;
    let (input, sig) = intent.rsplit_once('.').ok_or("compact JWS")?;
    issuer.verifying_key().verify_strict(
        input.as_bytes(),
        &ed25519_dalek::Signature::from_slice(&URL_SAFE_NO_PAD.decode(sig)?)?,
    )?;
    let claims = |token: &str| -> Result<Value, Error> {
        Ok(serde_json::from_slice(
            &URL_SAFE_NO_PAD.decode(token.split('.').nth(1).ok_or("claims")?)?,
        )?)
    };
    let outer = claims(intent)?;
    assert_eq!(outer["origin"], ORIGIN);
    assert_eq!(outer["session"], session.session_id.as_str());
    assert_eq!(outer["purpose"], "edo.document.sign_ukep");
    assert_eq!(outer["device"], key(&device));
    let inner = claims(outer["challenge"]["jwsCompact"].as_str().ok_or("custody")?)?;
    assert_eq!(inner["streebog256"], DIGEST);
    assert_eq!(
        inner["exp"].as_i64(),
        Some(inner["iat"].as_i64().ok_or("iat")? + 60)
    );
    assert_eq!(outer["exp"], inner["exp"]);
    let signature = json!({"cmsBytes":[98,101,115],"certThumbprintStribog":"ab".repeat(32),"signedAtEpochSeconds":now});
    let body = json!({"challenge":challenge,"signature":signature});
    let approval = URL_SAFE_NO_PAD.encode(
        device
            .sign(&canonicalize_jcs_bytes(
                &json!({"intent":intent,"signature":signature}),
            )?)
            .to_bytes(),
    );
    let submit = |tag: &str, origin: &str, k: &SigningKey, token: &str| {
        request("submit-signature", tag, origin, k, token)
            .header("x-human-actor-proof", token)
            .header("x-signing-intent", intent)
    };
    let approved = |tag: &str| {
        submit(tag, ORIGIN, &device, "operator").header("x-signing-approval", &approval)
    };
    for req in [
        submit("origin", "https://second.test", &device, "operator"),
        submit("device", ORIGIN, &other, "operator"),
        submit("session", ORIGIN, &device, "second"),
    ] {
        post(
            req.header("x-signing-approval", &approval),
            &body,
            403,
            DENY,
        )
        .await?;
    }
    post(
        submit("removed", ORIGIN, &device, "operator"),
        &body,
        403,
        DENY,
    )
    .await?;
    post(
        submit("invalid", ORIGIN, &device, "operator")
            .header("x-signing-approval", URL_SAFE_NO_PAD.encode([0; 64])),
        &body,
        403,
        DENY,
    )
    .await?;
    for (field, changed) in [
        ("challengeId", json!("chl_01J00000000000000000000001")),
        ("issuedAtEpochSeconds", json!(now - 60)),
        ("ttlSeconds", json!(61)),
        ("jwsCompact", json!("changed")),
        ("pin", json!("synthetic-pin")),
    ] {
        let mut altered = body.clone();
        altered["challenge"][field] = changed;
        post(approved(field), &altered, 403, DENY).await?;
    }
    let digest_only = inner["streebog256"].as_str().ok_or("digest")?;
    let fields = challenge["jwsCompact"]
        .as_str()
        .ok_or("inner")?
        .split('.')
        .collect::<Vec<_>>();
    let payload = String::from_utf8(URL_SAFE_NO_PAD.decode(fields[1])?)?
        .replace(digest_only, &"00".repeat(32));
    let mut wrong = body.clone();
    wrong["challenge"]["jwsCompact"] = json!(format!(
        "{}.{}.{}",
        fields[0],
        URL_SAFE_NO_PAD.encode(payload),
        fields[2]
    ));
    post(approved("digest"), &wrong, 403, DENY).await?;
    let mut wrong = body.clone();
    wrong["signature"]["cmsBytes"] = json!([98, 101, 116]);
    post(approved("bytes"), &wrong, 403, DENY).await?;
    let mut wrong = body.clone();
    wrong["signature"]["pin"] = json!("synthetic-pin");
    post(approved("signature-pin"), &wrong, 403, DENY).await?;
    let expiry = inner["iat"].as_i64().ok_or("iat")? + 60;
    f.state.set_clock_override_epoch_secs(Some(expiry));
    post(approved("expired"), &body, 403, DENY).await?;
    f.state.set_clock_override_epoch_secs(Some(expiry - 1));
    let result = post(approved("valid"), &body, 200, "").await?;
    f.state.set_clock_override_epoch_secs(Some(expiry));
    let replay = post(approved("valid"), &body, 200, "").await?;
    assert_eq!(replay["status"], "CADES_X_LONG_TYPE1");
    f.state.set_clock_override_epoch_secs(None);
    assert_eq!(result["status"], "CADES_X_LONG_TYPE1");
    assert_eq!(result["aggregateId"], id.as_str());
    post(approved("reused"), &body, 409, "aifina.edo.conflict").await?;
    let tx = f.host.begin_immediate_write().await?;
    let row:(i64,String,String)=tx.conn()?.query_row("SELECT count(*),lower(hex(payload_streebog256)),hex(cms_der) FROM doc_ukep_signature WHERE org_id=?1 AND envelope_id=?2 GROUP BY payload_streebog256,cms_der",(f.org.as_str(),id.as_str()),|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(row, (1, DIGEST.into(), "786C6F6E67".into()));
    tx.commit()?;
    assert_eq!(call(&f.app, "/api/v1/edo/mchd", None, "").await?.0, 200);
    Ok(())
}
