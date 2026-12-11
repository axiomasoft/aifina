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
    assert_eq!(err.code, "aifina.infra.storage_io");
    assert_eq!(read(cursor).await?, saved);
    Ok(())
}

#[tokio::test]
async fn ukep_http_proof_and_prepared_custody_bytes() -> Result<(), Error> {
    use aifina_store_sqlite::engines::ukep::Runtime;
    let mut f = setup_for(true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let now = jiff::Timestamp::now().as_second();
    let proof = HumanActorProof {
        actor_user_id: session.actor_id.clone(),
        session_id: session.session_id.clone(),
        proof_token: "signing-approval".into(),
        issued_at_epoch_seconds: now,
        max_age_seconds: 60,
    };
    let config = json!({"signers":[{"actorId":session.actor_id,"orgId":f.org,"principalInn":"7700000001","certThumbprint":"ab".repeat(32),"vaultId":aifina_core::PrefixedUlid::generate("pii")?,"requiresMandate":false}],"mandateDir":f._dir.path(),"libcadesPath":"","skziProduct":"fixture","skziVersion":"1","tsaUrl":"","cprrUrl":"https://registry.test/check","cprrPin":"12".repeat(32)});
    let runtime = Runtime::new(
        serde_json::from_value(config)?,
        SigningKey::from_bytes(&[17; 32]),
        Arc::new(Operator::default()),
        Arc::new(aifina_xml_xsd::Libxml2XsdValidator::new()),
    )?;
    f.state.register_human_actor_proof(proof);
    f.state.register_bearer_session("operator", session);
    let cas = Arc::new(LocalVaultCasAdapter::new(
        f._dir.path().join("cas"),
        Zeroizing::new([2; 32]),
    )?);
    let blob = cas
        .put_immutable_blob(
            &f.org,
            b"\xcf\xee\xe4",
            "application/octet-stream",
            "original-title",
        )
        .await?
        .blob_ref;
    let id = aifina_core::DocumentId::generate();
    let tx = f.host.begin_immediate_write().await?;
    tx.conn()?.execute("INSERT INTO doc_edo_envelope(org_id,id,operator_code,box_id,counterparty_participant_id,message_id,entity_id) VALUES(?1,?2,'DIADOC','box','party','message','entity')",(f.org.as_str(),id.as_str()))?;
    tx.conn()?.execute("INSERT INTO doc_edo_artifact(org_id,id,edo_state,custody_refs_jcs) VALUES(?1,?2,'IN_RECEIVED_RAW',?3)",(f.org.as_str(),id.as_str(),aifina_core::canonicalize_jcs_string(&[blob])?))?;
    tx.commit()?;
    f.app = Router::new();
    let state = Arc::get_mut(&mut f.state).ok_or("state shared")?;
    state.ukep = Some(Arc::new(runtime));
    state.custody = cas;
    f.app = build_router(f.state.clone());
    let root = format!("/api/v1/edo/envelopes/{id}");
    let path = format!("{root}/prepare-sign");
    let (status, _) = call(
        &f.app,
        &format!("{root}/submit-signature"),
        Some(&json!({})),
        "",
    )
    .await?;
    assert_eq!(status, 403);
    let (status, bytes) = call_with_key(
        &f.app,
        &path,
        Some(&json!({"humanProofToken":"signing-approval"})),
        "",
        "signing-prepare-http-001",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(body["data"]["payloadB64"], "z+7k");
    assert_eq!(body["data"]["challenge"]["ttlSeconds"], 60);
    assert_eq!(call(&f.app, "/api/v1/edo/mchd", None, "").await?.0, 200);
    Ok(())
}
