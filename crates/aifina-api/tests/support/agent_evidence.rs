//! Shared storage fixtures and wire expectations for both production MCP hosts.
use aifina_api::mcp::claim_check::ClaimCheckUri;
use aifina_core::{TenantCtx, canonicalize_jcs_string};
use aifina_ports::SemanticQuery;
use aifina_store_sqlite::adapters::agent_events::project;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub(super) type Check<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub(super) const COMPANY: &str = "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings)
        VALUES($1,$2,1,'Company','ZZ','USD','LEGAL_ENTITY',1,'ACTIVE','{}')";

pub(super) const HISTORIC: [&str; 3] = [
    "INSERT INTO agt_session(org_id,id,actor_id,created_at_ms) VALUES($1,'ses_01J00000000000000000000003','act_01J00000000000000000000004',10)",
    "INSERT INTO agt_run(org_id,id,session_id,started_at_ms,disclosed_tools_count) VALUES($1,'run_01J00000000000000000000005','ses_01J00000000000000000000003',11,4)",
    r#"INSERT INTO agt_events(org_id,id,run_id,tool_name,created_at_ms,arguments,result,metadata) VALUES($1,'evt_01J00000000000000000000006','run_01J00000000000000000000005','history',12,'{"period":"2025-12"}','{"isError":false}','{"source":"archive"}')"#,
];
pub(super) const HISTORY: &str = "SELECT s.id||'/'||s.actor_id||'/'||s.created_at_ms||'/'||r.id||'/'||r.started_at_ms||'/'||r.disclosed_tools_count||'/'||e.id||'/'||e.created_at_ms||'/'||e.arguments||'/'||e.result||'/'||e.metadata
 FROM agt_session s JOIN agt_run r ON (r.org_id,r.session_id)=(s.org_id,s.id)
 JOIN agt_events e ON (e.org_id,e.run_id)=(r.org_id,r.id) WHERE s.org_id=$1 AND e.tool_name='history' ORDER BY e.id";
pub(super) const OLD: &str = r#"ses_01J00000000000000000000003/act_01J00000000000000000000004/10/run_01J00000000000000000000005/11/4/evt_01J00000000000000000000006/12/{"period":"2025-12"}/{"isError":false}/{"source":"archive"}"#;
pub(super) const ACCOUNTS: [&str; 2] = [
    "WITH RECURSIVE seq(n) AS (SELECT 1000 UNION ALL SELECT n+1 FROM seq WHERE n<2599)
     INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
     SELECT $1,'acc_01J0000000000000000000'||n,1,CAST(n AS TEXT),'SHARED','active_passive','USD','2026-01-01' FROM seq",
    r#"INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at)
     SELECT org_id,'acv_'||substr(id,5),1,id,code,'balance',kind,TRUE,'{"en":"Account"}','/','2026-01-01',1 FROM fin_account WHERE org_id=$1"#,
];
pub(super) const CLOSE: &str =
    "UPDATE fin_account SET closed_on='2026-03-01' WHERE org_id=$1 AND code='1000'";
pub(super) const PREVIEW: &str = "aifina_skd_close_preview_month_close_osv";
pub(super) const EXPORT: &str = "aifina_skd_close_export_osv_xlsx";
pub(super) const EXCESS: &str = r#"{"content":[{"text":"RESULT_BUDGET_EXCEEDED","type":"text"}],"hint":"Narrow the filters or request an export.","isError":true}"#;
pub(super) const REPLY: &str = r#"{"id":11,"jsonrpc":"2.0","result":{"content":[{"text":"RESULT_BUDGET_EXCEEDED","type":"text"}],"hint":"Narrow the filters or request an export.","isError":true}}"#;

fn call(id: u32, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc":"2.0","method":"tools/call","id":id,"params":{"name":name,"arguments":arguments}})
}
pub(super) const ARGUMENT_LIMITS: [(usize, u16, &str); 3] = [
    (262_143, 400, "aifina.validation.invalid_payload"),
    (262_144, 400, "aifina.validation.invalid_payload"),
    (262_145, 413, "aifina.http.payload_too_large"),
];

pub(super) fn malformed(size: usize) -> Check<Value> {
    // At and below budget this reaches the closed schema, which rejects the extra key.
    let header = r#"{"extra":"é\"\\","period":"2026-03"}"#;
    let args = json!({"extra":format!("é\"\\{}","x".repeat(size-header.len())),"period":"2026-03"});
    assert_eq!(canonicalize_jcs_string(&args)?.len(), size);
    Ok(call(16, EXPORT, args))
}
pub(super) fn preview(id: u32) -> Value {
    let account = |n| format!("acc_01J0000000000000000000{n}");
    let postings: Vec<_>=(1000..2600).step_by(2).map(|n| {
        json!({"debit":account(n),"credit":account(n+1),"amount":{"minor":"1250050","currency":"USD"}})
    }).collect();
    call(id, PREVIEW, json!({"period":"2026-03","postings":postings}))
}
pub(super) fn export(month: &str) -> Value {
    call(12, EXPORT, json!({"period":month}))
}
pub(super) fn resource(uri: &str) -> Value {
    json!({"jsonrpc":"2.0","id":13,"method":"resources/read","params":{"uri":uri}})
}
pub(super) fn foreign(uri: &str) -> Value {
    call(
        14,
        "aifina_tax_validate_return_xsd_ks",
        json!({"blob_ref":uri}),
    )
}
pub(super) fn error(raw: &str, status: u16, code: &str) -> Check<Value> {
    let p: Value = serde_json::from_str(raw)?;
    assert_eq!(p["status"], status, "{p}");
    assert_eq!(p["code"], code, "{p}");
    let kind = match code {
        "aifina.validation.invalid_payload" => "urn:axioma:problem:validation:invalid-payload",
        "aifina.http.payload_too_large" => "urn:axioma:problem:http:payload-too-large",
        "aifina.auth.permission_denied" => "urn:axioma:problem:auth:permission-denied",
        "axioma.infra.upstream_unavailable" => "urn:axioma:problem:infra:upstream-unavailable",
        "aifina.idempotency.payload_mismatch" => {
            "urn:axioma:problem:unknown:aifina:idempotency:payload_mismatch"
        }
        "aifina.infra.sqlite_write_failed" => {
            "urn:axioma:problem:unknown:aifina:infra:sqlite_write_failed"
        }
        "aifina.agent.storage_failed" => "urn:axioma:problem:unknown:aifina:agent:storage_failed",
        "aifina.analytics.invalid_report" => {
            "urn:axioma:problem:unknown:aifina:analytics:invalid_report"
        }
        _ => return Err(format!("unmapped problem {code}").into()),
    };
    assert_eq!(p["type"], kind);
    Ok(p)
}
pub(super) fn link(raw: &str) -> Check<String> {
    let v: Value = serde_json::from_str(raw)?;
    let uri = v["result"]["content"][0]["uri"]
        .as_str()
        .ok_or_else(|| format!("no export link: {v}"))?;
    let suffix = uri
        .strip_prefix("mcp://aifina/exports/")
        .ok_or("resource URI")?;
    aifina_core::PrefixedUlid::parse_with_prefix("evt", &format!("evt_{suffix}"))?;
    assert_eq!(
        v,
        json!({"jsonrpc":"2.0","id":12,"result":{"isError":false,"content":[{"name":"OSV.xlsx","type":"resource_link","mimeType":"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet","uri":uri}]}})
    );
    Ok(uri.to_owned())
}
pub(super) fn claim(raw: &str, uri: &str) -> Check<Value> {
    let v: Value = serde_json::from_str(raw)?;
    let r = &v["result"]["contents"][0];
    assert_eq!(r["uri"], uri, "{v}");
    let c: Value = serde_json::from_str(r["text"].as_str().ok_or("claim")?)?;
    assert_eq!(c["pinnedWatermark"], "1");
    Ok(c)
}
pub(super) fn workbook(claim: &Value, bytes: &[u8]) -> Check {
    let addr: ClaimCheckUri = claim["uri"].as_str().ok_or("digest")?.parse()?;
    assert_eq!(addr.sha256_hex(), hex::encode(Sha256::digest(bytes)));
    assert_eq!(claim["sizeBytes"], bytes.len());
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    let mut xml = String::new();
    std::io::Read::read_to_string(&mut zip.by_name("xl/workbook.xml")?, &mut xml)?;
    assert!(xml.contains(r#"name="OSV""#));
    xml.clear();
    std::io::Read::read_to_string(&mut zip.by_name("xl/worksheets/sheet1.xml")?, &mut xml)?;
    assert!(xml.contains("turnoverDr (USD)") && xml.contains("turnoverCr (USD)"));
    assert_eq!(xml.matches("<v>123.45</v>").count(), 4);
    Ok(())
}
pub(super) async fn post(bus: &dyn aifina_ports::CommandBus, ctx: &TenantCtx, tag: &str) -> Check {
    let entry = aifina_core::JournalEntryId::generate();
    let mut event = aifina_testkit::journal_fixture::JournalFixture::new(
        ctx.org_id.as_str(),
        ctx.actor_id.as_str(),
        entry.as_str(),
        "2026-03-05",
        "acv_01J00000000000000000001002",
        "acv_01J00000000000000000001003",
    );
    event.currency = "USD";
    event.amount = 12345;
    event.statutory = true;
    let cmd = aifina_ports::CommandEnvelope {
        command_key: "ledger.post_manual_memo".into(),
        idempotency_key: format!("evidence-ledger-{tag}"),
        payload: serde_json::to_value(event.posting()?)?,
    };
    let c = TenantCtx {
        correlation_id: aifina_core::CommandReceiptId::generate(),
        ..ctx.clone()
    };
    assert!(!bus.dispatch(&c, cmd).await?.idempotency_replayed);
    Ok(())
}
pub(super) async fn projection(
    q: &dyn SemanticQuery,
    c: &TenantCtx,
    uri: &str,
    claim: &Value,
) -> Check {
    let filters = json!({"currency":"USD","bookCode":"RSBU","period":{"start":"2026-03-01","end":"2026-03-31"}});
    let page = q
        .execute(
            c,
            aifina_ports::QueryRequest {
                view_key: "reports.osv".into(),
                filters,
                cursor: None,
                limit: 10,
            },
        )
        .await?;
    assert_eq!(page.data["pinnedWatermark"], "2");
    assert_eq!(
        page.data["rows"][0]["turnoverDr"],
        json!({"currency":"USD","minor":"24690"})
    );
    let id = format!("evt_{}", uri.rsplit('/').next().ok_or("resource id")?);
    let p = project(q, c, &id).await?.data;
    // SHA-256 of the fixed JCS tuple [tool name, {"period":"2026-03"}].
    assert_eq!(
        p["event"]["metadata"]["fingerprint"],
        "445bb6b099f86ce2c4f9a42570d51eb46bfce398620d773145b2c40eec5953d3"
    );
    assert_eq!(p["event"]["metadata"]["claim"]["uri"], claim["uri"]);
    assert_eq!(p["event"]["metadata"]["claim"]["pinnedWatermark"], "1");
    assert_eq!(p["event"]["result"]["content"][0]["uri"], uri);
    let mut other = c.clone();
    other.actor_id = aifina_core::ActorId::generate();
    assert_eq!(project(q, &other, &id).await?.data["event"], Value::Null);
    other.actor_id = c.actor_id.clone();
    other.session_id = aifina_core::SessionId::generate();
    assert_eq!(project(q, &other, &id).await?.data["event"], Value::Null);
    let wrong = TenantCtx {
        tenant_id: aifina_core::TenantId::generate(),
        ..c.clone()
    };
    let e = project(q, &wrong, &id).await.err().ok_or("tenant bypass")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (403, "aifina.auth.permission_denied")
    );
    Ok(())
}

// The event ceiling includes the three canonical column values, without SQL delimiters.
pub(super) const INSERT: &str =
    "INSERT INTO agt_events(org_id,id,run_id,tool_name,created_at_ms,arguments,result,metadata)
 VALUES($1,$2,'run_01J00000000000000000000005','budget',13,$3,$4,$5)";
pub(super) const ORPHAN_CONFIRMATION: &str = "INSERT INTO agt_events(org_id,id,run_id,tool_name,created_at_ms,arguments,result,metadata,confirmation_id,hitl_decision)
 VALUES($1,'evt_01J00000000000000000000008','run_01J00000000000000000000005','approval',13,'{}','{}','{}','tok_01J00000000000000000000009','approve')";
pub(super) fn boundary(axis: usize, delta: i32) -> Check<[String; 3]> {
    let mut fields = ["{}".to_owned(), "{}".to_owned(), "{}".to_owned()];
    let bytes = usize::try_from([262144, 1048576, 2097152 - 4][axis] + delta)?;
    // Two quotes, two UTF-8 bytes and three two-byte escapes.
    fields[axis] = canonicalize_jcs_string(&format!("é\"\\\n{}", "x".repeat(bytes - 10)))?;
    assert_eq!(fields[axis].len(), bytes);
    Ok(fields)
}

pub(super) async fn duplicate(invoke: impl AsyncFn(bool) -> Check<String>) -> Check<String> {
    let gate = tokio::sync::Barrier::new(2);
    let send = async |peer| {
        gate.wait().await;
        invoke(peer).await
    };
    let (a, b) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(send(false), send(true))
    })
    .await?;
    let winner = a?;
    assert_eq!(winner, b?);
    link(&winner)?;
    Ok(winner)
}
