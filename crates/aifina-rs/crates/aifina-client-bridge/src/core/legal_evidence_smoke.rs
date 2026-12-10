use super::journal_host::{envelope, initialize};
use crate::{
    adapters::{NativeSemanticQuery, with_local_egress_port},
    api::{dispatch_command, query_metadata},
};
use aifina_core::{
    CommandReceiptId, DocumentId, OrgId, PartyId, PrefixedUlid, ProblemDetails,
    canonicalize_jcs_bytes, canonicalize_jcs_string,
};
use aifina_ports::{
    BoxFuture, CustodyBlobRef, EgressPort, EgressRequest, EgressResponse, FileCustodyPort,
    QueryRequest, SemanticQuery,
};
use aifina_store_sqlite::{adapters::legal_evidence::*, rusqlite::params};
use aifina_testkit::document_scenario::Call;
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{Cursor, Write},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tower::ServiceExt;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SEARCH_TOOL: &str = "aifina_skd_close_search_legal_rag_r0";
const CHECK_TOOL: &str = "aifina_edo_check_counterparty_54_1";
const CRM_TOOL: &str = "aifina_federation_check_counterparty_compliance_54_1";

struct Gateway(AtomicUsize);
impl EgressPort for Gateway {
    fn send_signed_or_pinned_request<'a>(
        &'a self,
        req: &'a EgressRequest,
    ) -> BoxFuture<'a, std::result::Result<EgressResponse, ProblemDetails>> {
        Box::pin(async move {
            self.0.fetch_add(1, Ordering::Relaxed);
            let request: Value =
                serde_json::from_slice(req.body_bytes.as_deref().unwrap_or_default())
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?;
            let d = json!({"org":request["org"],"party":request["party"],"observed_on":"2026-03-15","fresh_through":"2026-04-15","age_months":48,"staff":3,"changes":{},"risk":"Low","block":"None","status":{"terminated":false,"in_liquidation":false,"under_observation":false,"bankrupt":false,"disqualified":false,"invalid_id":false,"unreliable_particulars_days":0},"debt":{"minor":"0","currency":"RUB"},"bad_supplier":false});
            Ok(EgressResponse {
                status_code: if request["asOf"] == "2026-03-16" {
                    503
                } else {
                    200
                },
                headers: Default::default(),
                body_bytes: canonicalize_jcs_bytes(&d)
                    .map_err(aifina_store_sqlite::adapters::hitl::invalid)?,
            })
        })
    }
}
fn archive() -> Result<(Vec<u8>, String, String)> {
    let sk = SigningKey::from_bytes(&[71; 32]);
    let key = hex::encode(sk.verifying_key().as_bytes());
    let norm = PrefixedUlid::generate("norm")?;
    let docs = [DocumentId::generate(), DocumentId::generate()];
    let periods = [
        json!({"valid_from":"2026-01-01","valid_to":"2026-03-01","published_at":"2026-01-01"}),
        json!({"valid_from":"2026-03-01","valid_to":null,"published_at":"2026-03-10"}),
    ];
    let ids = docs
        .each_ref()
        .map(|d| json!({"revision":d,"norm_id":norm}));
    let texts = ["Clause 17", "Clause 23"];
    let file = canonicalize_jcs_bytes(&json!({
        "revisions":([0,1].map(|i|json!({"revision":docs[i],"source_ref":"Gazette","signing_key_ref":key,"sha256":Sha256::digest(texts[i]).to_vec(),"period":periods[i],"text":texts[i]}))),
        "norms":([0,1].map(|i|json!({"key":ids[i],"period":periods[i],"start":0,"end":9,"verbatim":texts[i]}))),
        "headings":([0,1].map(|i|json!({"key":ids[i],"period":periods[i],"heading":"Rules"}))),
        "edges":[{"from":ids[0],"to":ids[1],"period":periods[1]}]}))?;
    let digest = hex::encode(Sha256::digest(&file));
    let manifest = canonicalize_jcs_bytes(
        &json!({"contentPackVersion":2,"files":[{"path":"legal.json","size_bytes":file.len(),"sha256":digest}]}),
    )?;
    let signature = sk.sign(&manifest).to_bytes();
    let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [
        ("legal.json", file.as_slice()),
        ("manifest.jcs.json", &manifest),
        ("manifest.jcs.sig", &signature),
    ] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())?;
        zip.write_all(bytes)?;
    }
    Ok((zip.finish()?.into_inner(), digest, key))
}
#[tokio::test]
async fn legal_evidence_native_command_custody_and_tools() -> Result<()> {
    if std::env::var_os("AIFINA_DILIGENCE_SMOKE_CHILD").is_none() {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("config.json");
        std::fs::write(dir.path().join("signer"), [29; 32])?;
        std::fs::write(
            &path,
            canonicalize_jcs_bytes(
                &json!({"registry":{"uri":"https://registry.example/check","pin":"f".repeat(64),"threshold":{"minor":"100000","currency":"RUB"}},"gateway_config":"gateway","signing_key":"signer"}),
            )?,
        )?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .arg("legal_evidence_native_command_custody_and_tools")
            .env("AIFINA_DILIGENCE_SMOKE_CHILD", "1")
            .env("AIFINA_DILIGENCE_CONFIG", path)
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let (_dir, _db, _seal, org, init) = initialize().await?;
    let engine = &init.core.engine;
    let ctx = engine.local_tenant_context(CommandReceiptId::generate())?;
    let party = PartyId::generate();
    let foreign = OrgId::generate();
    let (bytes, digest, pubkey) = archive()?;
    let tx = engine.host.begin_immediate_write().await?;
    let db = tx.conn()?;
    for o in [&org, &foreign] {
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",params![o.as_str(),ctx.tenant_id.as_str()])?;
    }
    db.execute("INSERT INTO party_party(org_id,id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path) VALUES(?1,?2,1,'org','Company','company','{}',1,0,'/')",[org.as_str(),party.as_str()])?;
    db.execute("INSERT INTO regc_package(id,created_at,version,channel,scope,content_schema_version,signature_meta,manifest_hash,pack_kind) VALUES(?1,1,'1','stable','global',2,?2,?3,'legal_evidence')",params![PrefixedUlid::generate("pkg")?.as_str(),canonicalize_jcs_string(&json!({"legalVerifyKeyHex":pubkey,"legalEvidenceSha256":digest}))?,hex::encode(Sha256::digest(&bytes))])?;
    tx.commit()?;
    let gateway = Arc::new(Gateway(AtomicUsize::new(0)));
    let send = async |k: &'static str, tag: &str, v: Value| {
        with_local_egress_port(
            gateway.clone(),
            dispatch_command(
                &init.core,
                envelope(&org, Call::new(k, tag, v)).expect("fixture envelope"),
            ),
        )
        .await
    };
    send(
        IMPORT,
        "signed-law",
        json!({"archive_base64":STANDARD.encode(bytes)}),
    )
    .await?;
    let tool = async |name: &str, args: Value| -> Result<Value> {
        let req = json!({"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":name,"arguments":args}});
        let reply: Value = serde_json::from_str(
            &query_metadata(&init.core, "/mcp/v1".into(), canonicalize_jcs_string(&req)?).await?,
        )?;
        Ok(match reply["result"]["content"][0]["text"].as_str() {
            Some(s) => serde_json::from_str(s)?,
            None => reply,
        })
    };
    for (date, quote) in [("2026-02-28", "Clause 17"), ("2026-03-01", "Clause 23")] {
        let r = tool(SEARCH_TOOL, json!({"query":"Clause","economic_date":date})).await?;
        assert_eq!(r["cards"][0]["quote"], quote, "{r}");
    }
    assert_eq!(
        tool(
            SEARCH_TOOL,
            json!({"query":"Clause","economic_date":"2026-03-01","knowledge_date":"2026-03-09"})
        )
        .await?["status"],
        "AbstainInsufficientEvidence"
    );
    assert!(tool(SEARCH_TOOL, json!({"query":"Clause"})).await?["status"].is_number());
    let mut deal = json!({"as_of":"2026-03-15","party_id":party,"amount":{"minor":"43","currency":"RUB"},"prepayment":true});
    let successful = send(REFRESH, "registry", deal.clone()).await?;
    let replay = send(REFRESH, "registry", deal.clone()).await?;
    assert_eq!(successful.aggregate_id, replay.aggregate_id);
    assert!(replay.idempotency_replayed);
    deal["as_of"] = json!("2026-03-16");
    assert_eq!(
        send(REFRESH, "registry", deal.clone())
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        send(REFRESH, "failed-registry", deal)
            .await
            .unwrap_err()
            .status,
        503
    );
    assert_eq!(gateway.0.load(Ordering::Relaxed), 2);
    let args = json!({"party_id":party});
    let full = tool(CHECK_TOOL, args.clone()).await?;
    let crm = tool(CRM_TOOL, args.clone()).await?;
    assert_eq!(full["disposition"], "Green", "{full}");
    assert_eq!(full["score"], 100);
    assert_eq!(crm["disposition"], full["disposition"]);
    assert_eq!(crm.as_object().map(|o| o.len()), Some(3));
    let mut state = aifina_api::ApiState::new(Default::default(), Default::default());
    let now = 1_800_000_000;
    state.set_clock_override_epoch_secs(Some(now));
    state.command_bus = engine.command_bus.clone();
    state.custody = engine.cas.clone();
    state.semantic_query = Arc::new(NativeSemanticQuery(engine.host.clone()));
    let placements = serde_json::from_value(json!([{
        "account_id":"01963a80-7c10-7000-8000-112233445566","company_id":"01963a80-7c10-7000-8000-aabbccddeeff",
        "tenant_id":ctx.tenant_id,"org_id":org,"principals":[{"actor_id":ctx.actor_id,"actor_kind":"human",
        "role":"chief_accountant","persona":"chief_accountant","staff_epoch":1}]
    }]))?;
    state
        .configure_sibling_sqlite(engine.host.clone(), placements)
        .await?;
    let signer = SigningKey::from_bytes(&[55; 32]);
    state
        .sibling_verifying_keys
        .insert("crm".into(), signer.verifying_key());
    state.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: ctx.session_id.to_string(),
            org_id: org.clone(),
            user_id: ctx.actor_id.to_string(),
            role_id: aifina_authz::PersonaId::ChiefAccountant
                .builtin_role_key()
                .into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "test-host".into(),
            grant_reason: "Legal evidence transport".into(),
        },
        aifina_authz::SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(
        "legal-reader",
        aifina_api::BearerSession {
            tenant_id: ctx.tenant_id.clone(),
            org_id: org.clone(),
            actor_id: ctx.actor_id.clone(),
            actor_kind: ctx.actor_kind,
            session_id: ctx.session_id.clone(),
            active_role_id: "chief_accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let app = aifina_api::build_router(Arc::new(state));
    let report =
        json!({"name":"aifina_skd_close_export_osv_xlsx","arguments":{"period":"2026-03"}});
    let direct = async || -> Result<Value> {
        let req = Request::post("/api/v1/assistant/report")
            .header("Authorization", "Bearer legal-reader")
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "assistant-march-report");
        let reply = app
            .clone()
            .oneshot(req.body(Body::from(canonicalize_jcs_bytes(&report)?))?)
            .await?;
        Ok(serde_json::from_slice(
            &to_bytes(reply.into_body(), 1 << 20).await?,
        )?)
    };
    let first = direct().await?;
    assert_eq!(first["result"]["isError"], false, "{first}");
    assert_eq!(direct().await?, first);
    let search = json!({"query":"Clause","economic_date":"2026-03-01"});
    for (name, arguments, expected) in [
        (CHECK_TOOL, args.clone(), full.clone()),
        (CRM_TOOL, args.clone(), crm.clone()),
        (
            SEARCH_TOOL,
            search.clone(),
            tool(SEARCH_TOOL, search).await?,
        ),
    ] {
        let mut req = Request::post("/mcp/v1")
            .header("Content-Type", "application/json")
            .header("MCP-Protocol-Version", "2026-07-28")
            .header("Mcp-Method", "tools/call")
            .header("Mcp-Name", name);
        if name == CRM_TOOL {
            use base64::engine::general_purpose::URL_SAFE_NO_PAD as URL;
            let h = json!({"alg":"EdDSA","crv":"Ed25519","typ":"axioma.sibling+jwt","kid":"crm"});
            let c = json!({"iss":"urn:axioma:flexcrm","aud":"urn:axioma:aifina","jti":"legal-smoke","iat":now,"exp":now+40,"account_id":ctx.tenant_id,"company_id":org,"subject_id":ctx.actor_id,"active_role_id":"chief_accountant","crm_policy_epoch":1,"aifina_policy_epoch":1,"actor_kind":"human"});
            let signed = format!(
                "{}.{}",
                URL.encode(canonicalize_jcs_bytes(&h)?),
                URL.encode(canonicalize_jcs_bytes(&c)?)
            );
            req = req.header(
                "X-Flex-Sibling-Token",
                format!(
                    "{signed}.{}",
                    URL.encode(signer.sign(signed.as_bytes()).to_bytes())
                ),
            );
        } else {
            req = req.header("Authorization", "Bearer legal-reader");
        }
        let rpc = json!({"jsonrpc":"2.0","id":42,"method":"tools/call","params":{"name":name,"arguments":arguments}});
        let reply = app
            .clone()
            .oneshot(req.body(Body::from(canonicalize_jcs_bytes(&rpc)?))?)
            .await?;
        let body: Value = serde_json::from_slice(&to_bytes(reply.into_body(), 1 << 20).await?)?;
        let value: Value = serde_json::from_str(
            body["result"]["content"][0]["text"]
                .as_str()
                .ok_or_else(|| body.to_string())?,
        )?;
        assert_eq!(value, expected, "{name}");
    }
    let id = CustodyBlobRef(full["dossierRef"].as_str().ok_or("missing dossier")?.into());
    let pdf = engine.cas.get_blob_stream(&org, &id, None, None).await?;
    let document = lopdf::Document::load_mem(&pdf)?;
    let stream = document
        .objects
        .values()
        .filter_map(|o| o.as_stream().ok())
        .find(|s| s.dict.get(b"Type").and_then(|v| v.as_name()).ok() == Some(b"EmbeddedFile"))
        .ok_or("missing dossier attachment")?;
    let xml = String::from_utf8(
        stream
            .decompressed_content()
            .unwrap_or_else(|_| stream.content.clone()),
    )?;
    let element = |tag: &str| -> Result<Vec<u8>> {
        let (_, after) = xml
            .split_once(&format!("<{tag} "))
            .ok_or("missing evidence")?;
        let (_, data) = after.split_once('>').ok_or("bad element")?;
        Ok(STANDARD.decode(data.split('<').next().ok_or("missing bytes")?)?)
    };
    let manifest = element("manifest")?;
    let signature = ed25519_dalek::Signature::from_slice(&element("signature")?)?;
    SigningKey::from_bytes(&[29; 32])
        .verifying_key()
        .verify_strict(&manifest, &signature)?;
    let signed: Value = serde_json::from_slice(&manifest)?;
    assert_eq!(canonicalize_jcs_bytes(&signed)?, manifest);
    assert_eq!(
        signed["manifest"]["status"]["Observed"]["extract"]["sha256"],
        json!(Sha256::digest(element("extract")?).to_vec())
    );
    assert_eq!(
        engine.cas.delete_blob(&org, &id).await.unwrap_err().status,
        423
    );
    let mut other = ctx.clone();
    other.org_id = foreign;
    let query = QueryRequest {
        view_key: CHECK.into(),
        filters: args,
        limit: 1,
        cursor: None,
    };
    assert_eq!(
        NativeSemanticQuery(engine.host.clone())
            .execute(&other, query.clone())
            .await?
            .data["disposition"],
        "Incomplete"
    );
    other.active_role_id = "unassigned".into();
    assert_eq!(
        NativeSemanticQuery(engine.host.clone())
            .execute(&other, query)
            .await
            .unwrap_err()
            .status,
        403
    );
    let tx = engine.host.begin_immediate_write().await?;
    let (count,edges):(i64,i64)=tx.conn()?.query_row("SELECT (SELECT count(*) FROM pty_due_diligence_check),(SELECT count(*) FROM kk_legal_cross_ref_edges)",[],|r|Ok((r.get(0)?,r.get(1)?)))?;
    assert_eq!((count, edges), (1, 1));
    tx.commit()?;
    Ok(())
}
