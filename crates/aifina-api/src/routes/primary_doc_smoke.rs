use super::*;
const FIXTURE: &str = include_str!("../../../aifina-testkit/fixtures/primary_document/create.json");
#[tokio::test]
async fn primary_doc_http_post_read_and_render() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    f.state.register_bearer_session("operator", session);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch("CREATE TABLE sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;")?;
    db.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", f.org.as_str()),
    )?;
    tx.commit()?;
    let create: Value = serde_json::from_str(FIXTURE)?;
    let root = "/api/v1/docs/primary";
    let path = format!(
        "{root}/{}",
        create["document"]["header"]["id"].as_str().ok_or("id")?
    );
    let (status, bytes) =
        call_with_key(&f.app, root, Some(&create), "", "primary-draft-test").await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
    let post: Value = serde_json::from_str(include_str!(
        "../../../aifina-testkit/fixtures/primary_document/post.json"
    ))?;
    let send = || call_with_key(&f.app, &path, None, "", "primary-query-test");
    let (status, bytes) = call_with_key(
        &f.app,
        &format!("{path}/post"),
        Some(&post),
        "",
        "primary-post-test",
    )
    .await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
    for _ in 0..2 {
        let (status, bytes) = send().await?;
        assert_eq!(status, 200, "{}", String::from_utf8_lossy(&bytes));
        assert_eq!(
            canonicalize_jcs_bytes(&serde_json::from_slice::<Value>(&bytes)?["data"])?,
            canonicalize_jcs_bytes(&create["document"])?
        );
    }
    let tx = f.host.begin_immediate_write().await?;
    let row:(i64,i64,String)=tx.conn()?.query_row("SELECT m.qty_micro,m.amount_minor,h.status FROM accum_generic_movement m JOIN doc_header h ON h.org_id=m.org_id AND h.id=m.recorder_doc_id WHERE m.org_id=?1",[f.org.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
    assert_eq!(row, (2_000_000, 12_200, "POSTED".into()));
    tx.commit()?;
    let render = format!("{path}/render-pdf");
    let stamp = json!({"stampMode":{"mode":"facsimile","signer_name":"A","signer_title":"B"}});
    let (status, raw) =
        call_with_key(&f.app, &render, Some(&stamp), "", "primary-facsimile-test").await?;
    assert_eq!(status, 422);
    assert_eq!(
        serde_json::from_slice::<Value>(&raw)?["code"],
        "aifina.render.facsimile_forbidden_on_statutory_doc"
    );
    let (status, pdf) =
        call_with_key(&f.app, &render, Some(&json!({})), "", "primary-render-test").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&pdf));
    assert!(pdf.starts_with(b"%PDF-"));
    Ok(())
}

struct CustodyBus {
    local: Arc<Local>,
    cas: Arc<aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter>,
    receipts: std::path::PathBuf,
}
impl CommandBus for CustodyBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        mut cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, aifina_core::ProblemDetails>> {
        Box::pin(async move {
            use aifina_store_sqlite::engines::ocr;
            assert_eq!(cmd.command_key, ocr::INTAKE);
            let input =
                aifina_core::canonicalize_jcs_string(&cmd.payload).expect("canonical request");
            let facts = ocr::prepare(self.cas.as_ref(), &self.receipts, ctx, &input).await?;
            cmd.payload = serde_json::to_value(facts).expect("typed OCR facts");
            self.local.dispatch(ctx, cmd).await
        })
    }
}

#[tokio::test]
async fn ocr_clean_qr_http_draft_replay_and_org_isolation() -> Result<(), Error> {
    use aifina_store_sqlite::engines::ocr;
    use aifina_store_sqlite::local_vault_cas_adapter::LocalVaultCasAdapter;
    let f = setup_schema(false, true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    let dir = f._dir.path();
    let cas = Arc::new(LocalVaultCasAdapter::new(
        dir.join("vault"),
        Zeroizing::new([7; 32]),
    )?);
    let qr = include_bytes!("../../../aifina-testkit/fixtures/primary_document/fiscal_qr.png");
    let receipt = cas
        .put_immutable_blob(&f.org, qr, "image/png", "fixture-custody-qr")
        .await?;
    let receipts = dir.join("receipts");
    let scan_dir = receipts
        .join(session.tenant_id.as_str())
        .join(f.org.as_str());
    std::fs::create_dir_all(&scan_dir)?;
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    state.authz = f.state.authz.clone();
    state.register_bearer_session("operator", session.clone());
    state.command_bus = Arc::new(CustodyBus {
        local: f.local.clone(),
        cas: cas.clone(),
        receipts,
    });
    state.semantic_query = f.local.clone();
    let app = build_router(Arc::new(state));
    let path = "/api/v1/docs/ocr/intake";
    let input = json!({"blobRef":receipt.blob_ref});
    let (status, _) = call_with_key(&app, path, Some(&input), "", "ocr-no-scan-000001").await?;
    assert_eq!(status, 422);
    std::fs::write(
        scan_dir.join(format!("{}.json", receipt.sha256_hex)),
        canonicalize_jcs_bytes(
            &json!({"engine":"ClamAV","version":[1,5,5],"verdict":"CLEAN","sizeBytes":qr.len(),"mimeType":"image/png"}),
        )?,
    )?;
    let mut id = String::new();
    for key in [
        "ocr-http-replay-0001",
        "ocr-http-replay-0001",
        "ocr-same-blob-000002",
    ] {
        let (status, bytes) = call_with_key(&app, path, Some(&input), "", key).await?;
        assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));
        let result = serde_json::from_slice::<Value>(&bytes)?;
        let saved = result["data"]["aggregateId"]
            .as_str()
            .ok_or("missing draft")?;
        if !id.is_empty() {
            assert_eq!(id, saved)
        }
        id = saved.to_owned();
    }
    let (status, body) = call(&app, &format!("/api/v1/docs/ocr/drafts/{id}"), None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&body));
    let mut draft = serde_json::from_slice::<Value>(&body)?["data"].clone();
    assert_eq!(draft["orgId"], json!(f.org));
    assert_eq!(
        draft["facts"]["amount"],
        json!({"minor":"24400000","currency":"RUB"})
    );
    assert_eq!(draft["becQuarantineHold"], false);
    let hash = draft
        .as_object_mut()
        .ok_or("draft")?
        .remove("factsHash")
        .ok_or("hash")?;
    assert_eq!(hash, aifina_core::jcs_sha256_hex(&draft)?);
    let mut other = f.local.1.get().ok_or("query context")?.clone();
    other.org_id = OrgId::generate();
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,0,'other','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",[other.org_id.as_str(),session.tenant_id.as_str()])?;
    let counts:(i64,i64,i64,i64)=db.query_row("SELECT (SELECT count(*) FROM doc_draft_entry WHERE org_id=?1 AND status='DRAFT' AND journal_entry_id IS NULL),(SELECT count(*) FROM sys_audit_record WHERE org_id=?1 AND action='OCR_DRAFT_STAGED'),(SELECT count(*) FROM fin_journal_entry),(SELECT count(*) FROM bnk_payment_order_58n)",[f.org.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
    assert_eq!(counts, (1, 1, 0, 0));
    tx.commit()?;
    let denied = f
        .local
        .execute(
            &other,
            QueryRequest {
                view_key: ocr::GET.into(),
                filters: json!({"id":id}),
                cursor: None,
                limit: 1,
            },
        )
        .await
        .expect_err("foreign draft");
    assert_eq!(denied.status, 404);
    let bank_qr=b"ST00012|Name=Vendor|PersonalAcc=00000000000000000001|BankName=Bank|BIC=000000001|CorrespAcc=00000000000000000002|Sum=1350";
    let bank = cas
        .put_immutable_blob(&f.org, bank_qr, "text/plain", "fixture-bank-qr")
        .await?;
    std::fs::write(
        scan_dir.join(format!("{}.json", bank.sha256_hex)),
        canonicalize_jcs_bytes(
            &json!({"engine":"ClamAV","version":[1,5,5],"verdict":"CLEAN","sizeBytes":bank_qr.len(),"mimeType":"text/plain"}),
        )?,
    )?;
    let (status, response) = call_with_key(
        &app,
        path,
        Some(&json!({"blobRef":bank.blob_ref})),
        "",
        "ocr-unverified-bank-0001",
    )
    .await?;
    assert_eq!(status, 201);
    let response: Value = serde_json::from_slice(&response)?;
    let held_id = response["data"]["aggregateId"]
        .as_str()
        .ok_or("missing held draft")?;
    let (status, response) = call(
        &app,
        &format!("/api/v1/docs/ocr/drafts/{held_id}"),
        None,
        "",
    )
    .await?;
    assert_eq!(status, 200);
    let response: Value = serde_json::from_slice(&response)?;
    assert_eq!(response["data"]["block"], "BEC_BANK_ACCOUNT_MISMATCH");
    assert_eq!(response["data"]["becQuarantineHold"], true);

    assert_eq!(
        crate::build_canonical_openapi_jcs(),
        include_str!("../../../../contracts/openapi/aifina-v1.openapi.json").trim_end()
    );
    Ok(())
}

#[tokio::test]
async fn archive_wiring_smoke() -> Result<(), Error> {
    // Spawn with a private deployment schema directory, leaving parallel tests' environment untouched.
    const CHILD: &str = "AIFINA_ARCHIVE_SMOKE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let schemas = tempfile::tempdir()?;
        std::fs::write(
            schemas.path().join("ON_DOCNPNO_5_03.xsd"),
            r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema"><xs:element name="Файл"><xs:complexType><xs:sequence><xs:element name="Документ"><xs:complexType><xs:sequence><xs:element name="СвОтпрДок" type="xs:anyType"/><xs:element name="СвПолДок" type="xs:anyType"/><xs:element name="СвНП" type="xs:anyType"/><xs:element name="Подписант" type="xs:anyType"/><xs:element name="ДокПредстНО" type="xs:anyType"/></xs:sequence><xs:attribute name="КНД" fixed="1184002" use="required"/><xs:attribute name="ДатаДок" use="required"/></xs:complexType></xs:element></xs:sequence><xs:attribute name="ИдФайл" use="required"/><xs:attribute name="ВерсПрог" use="required"/><xs:attribute name="ВерсФорм" fixed="5.03" use="required"/></xs:complexType></xs:element></xs:schema>"#,
        )?;
        let result = std::process::Command::new(std::env::current_exe()?)
            .args(["archive_wiring_smoke", "--nocapture"])
            .env(CHILD, "1")
            .env("AIFINA_PRIMARY_XSD_DIR", schemas.path())
            .output()?;
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        return Ok(());
    }
    use base64::{Engine, engine::general_purpose::STANDARD};
    let f = setup_schema(false, true).await?;
    let session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    f.state.register_bearer_session("operator", session);
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    // This HTTP fixture installs the SDK tables. Include the native custody DDL used at bootstrap.
    db.execute_batch(include_str!(
        "../../../aifina-store-sqlite/sql/sys_outbox.sql"
    ))?;
    let native = include_str!(
        "../../../aifina-store-sqlite/sql/0002_org_local_epoch_cdc_and_runtime_lineage.sql"
    );
    let start = native
        .find("CREATE TABLE IF NOT EXISTS custody_blob")
        .ok_or("custody DDL")?;
    let ddl = native[start..]
        .split_once(") STRICT;")
        .ok_or("custody table")?
        .0;
    db.execute_batch(&format!("{ddl}) STRICT;"))?;
    db.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", f.org.as_str()),
    )?;
    let demand = aifina_core::TaxId::generate();
    let flow = aifina_core::TaxId::generate();
    db.execute("INSERT INTO ru_tks_docflow(org_id,id,operator_name,operator_docflow_id,state,updated_at_ms) VALUES(?1,?2,'KONTUR_EXTERN','received','ACCEPTED',0)",[f.org.as_str(),flow.as_str()])?;
    db.execute("INSERT INTO ru_tks_demand(org_id,id,docflow_id,demand_number,form_knd,article,delivered_on,received_on,receipt_due_on,answer_due_on,fns_authority_code) VALUES(?1,?2,?3,'1165013_1','1165050','93','2026-03-01','2026-03-02','2026-03-09','2026-03-16','7701')",[f.org.as_str(),demand.as_str(),flow.as_str()])?;
    tx.commit()?;
    let mut create: Value = serde_json::from_str(FIXTURE)?;
    let bytes = b"<original/>\r\n";
    create["renderData"] = json!({"original":{"fileId":"example","xmlBase64":STANDARD.encode(bytes)},"signature":STANDARD.encode(b"detached")});
    let id = create["document"]["header"]["id"].as_str().ok_or("id")?;
    let (status, raw) = call_with_key(
        &f.app,
        "/api/v1/docs/primary",
        Some(&create),
        "",
        "archive-document-create",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let root = format!("/api/v1/docs/archive/{id}");
    let seal = json!({"retentionRule":"FIVE_YEARS"});
    for (key, expected) in [("archive-seal-first", 201), ("archive-seal-second", 423)] {
        let (status, raw) =
            call_with_key(&f.app, &format!("{root}/seal"), Some(&seal), "", key).await?;
        assert_eq!(status, expected, "{}", String::from_utf8_lossy(&raw));
    }
    let (status, raw) = call(&f.app, &format!("{root}/manifest"), None, "").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&raw));
    let manifest: Value = serde_json::from_slice(&raw)?;
    assert_eq!(manifest["data"]["retainUntil"], "2031-12-31");
    assert_eq!(manifest["data"]["artifacts"][0]["filename"], "example.xml");
    let body = json!({"fileId":"ON_DOCNPNO_7701_7701_01","sender":{"name":"Организация","inn":"7701234567","kpp":"770101001"},"authorityName":"ИФНС","signerSurname":"Иванов","signerName":"Иван","items":[{"docId":id,"itemCode":"1.01","documentKnd":"1115131"}]});
    let (status, raw) = call_with_key(
        &f.app,
        &format!("/api/v1/tax/demands/{demand}/build-package"),
        Some(&body),
        "",
        "archive-demand-build",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&raw));
    let result: Value = serde_json::from_slice(&raw)?;
    let package = STANDARD.decode(result["data"]["packageB64"].as_str().ok_or("package")?)?;
    assert!(package.windows(bytes.len()).any(|w| w == bytes));
    assert_eq!(result["data"]["formKnd"], "1184076");
    let prepared = result["data"]["submissionId"]
        .as_str()
        .ok_or("prepared package")?;
    let (status, _) = call_with_key(
        &f.app,
        &format!("/api/v1/tax/returns/{prepared}/submit"),
        Some(&json!({"authorityCode":"7701","signatureB64":"AA=="})),
        "",
        "archive-unapproved-submit",
    )
    .await?;
    assert_eq!(status, 403);
    Ok(())
}

#[tokio::test]
async fn primary_doc_direct_link_denies_owner_and_allows_authorized_role() -> Result<(), Error> {
    let f = setup_schema(false, true).await?;
    let chief_session = treasury::persona_session(&f, PersonaId::ChiefAccountant)?;
    f.state
        .register_bearer_session("operator", chief_session.clone());
    let tx = f.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch("CREATE TABLE sys_doc_sequence(series_key TEXT PRIMARY KEY,last_number INTEGER NOT NULL) STRICT;")?;
    db.execute_batch(
        &include_str!("../../../aifina-testkit/fixtures/primary_document/seed.sql")
            .replace("{org}", f.org.as_str()),
    )?;
    tx.commit()?;

    let create: Value = serde_json::from_str(FIXTURE)?;
    let doc_id = create["document"]["header"]["id"].as_str().ok_or("id")?;
    let dir_id = create["directionId"].as_str().ok_or("directionId")?;
    let path = format!("/api/v1/docs/primary/{doc_id}");
    let (status, bytes) = call_with_key(
        &f.app,
        "/api/v1/docs/primary",
        Some(&create),
        "",
        "basis-draft-test-0001",
    )
    .await?;
    assert_eq!(status, 201, "{}", String::from_utf8_lossy(&bytes));

    // Direct link under base Owner must be rejected with 403 and leak no document fields.
    let mut owner_session = treasury::persona_session(&f, PersonaId::Owner)?;
    owner_session.visible_direction_ids = dir_id.to_owned();
    f.state.register_bearer_session("operator", owner_session);
    let (status, denied_bytes) =
        call_with_key(&f.app, &path, None, "", "basis-owner-direct-01").await?;
    assert_eq!(status, 403, "{}", String::from_utf8_lossy(&denied_bytes));
    let denied_text = String::from_utf8_lossy(&denied_bytes);
    assert!(!denied_text.contains(doc_id));
    assert!(!denied_text.contains(dir_id));
    assert!(!denied_text.contains("12200"));
    assert!(!denied_text.contains("\"lines\""));

    // Repeat under authorized ChiefAccountant with matching direction opens the document.
    let mut scoped_chief = chief_session.clone();
    scoped_chief.visible_direction_ids = dir_id.to_owned();
    f.state.register_bearer_session("operator", scoped_chief);
    let (status, allowed_bytes) =
        call_with_key(&f.app, &path, None, "", "basis-chief-direct-01").await?;
    assert_eq!(status, 200, "{}", String::from_utf8_lossy(&allowed_bytes));
    assert_eq!(
        serde_json::from_slice::<Value>(&allowed_bytes)?["data"]["header"]["id"],
        json!(doc_id)
    );

    // Direction-restricted ChiefAccountant receives indistinguishable 404 for hidden vs missing.
    let mut hidden_chief = chief_session;
    hidden_chief.visible_direction_ids = "dir_01J00000000000000000000099".to_owned();
    f.state.register_bearer_session("operator", hidden_chief);
    let (hidden_status, hidden_bytes) =
        call_with_key(&f.app, &path, None, "", "basis-hidden-dir-0001").await?;
    let (missing_status, missing_bytes) = call_with_key(
        &f.app,
        "/api/v1/docs/primary/doc_01J00000000000000000000099",
        None,
        "",
        "basis-missing-doc-001",
    )
    .await?;
    assert_eq!(hidden_status, 404);
    assert_eq!(missing_status, 404);
    assert_eq!(
        serde_json::from_slice::<Value>(&hidden_bytes)?["code"],
        serde_json::from_slice::<Value>(&missing_bytes)?["code"]
    );
    let hidden_text = String::from_utf8_lossy(&hidden_bytes);
    assert!(!hidden_text.contains(dir_id));
    assert!(!hidden_text.contains("12200"));
    Ok(())
}

#[path = "handoff_and_export_smoke.rs"]
mod handoff_and_export;
#[path = "persona_smoke.rs"]
mod persona;
#[path = "role_views_smoke.rs"]
mod role_views;
