use super::*;
use crate::{
    build_router,
    wire::{sibling_host, sibling_test_token},
};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::flexcrm::Placement;
use aifina_core::canonicalize_jcs_bytes;
use axum::{body::to_bytes, http::Request};
use tower::ServiceExt;
type Error = Box<dyn std::error::Error>;

#[tokio::test]
async fn sibling_disclosure_and_dispatch() -> Result<(), Error> {
    let mut pins = Vec::new();
    for (_, t) in catalog::ToolCatalog::canonical()?.iter() {
        if let catalog::ToolId::Federation(n) = t.id {
            pins.push((n, serde_json::to_value(t.descriptor()?)?))
        }
    }
    pins.sort_by_key(|(n, _)| *n);
    let descriptors: Vec<_> = pins.into_iter().map(|(_, d)| d).collect();
    assert_eq!(descriptors.len(), 6);
    assert_eq!(
        canonicalize_jcs_bytes(&descriptors)?,
        include_bytes!("../../../../../../contracts/seams/flexcrm_pinned_mcp_tools.jcs.json")
            .as_slice()
    );
    for d in &descriptors {
        let schema = &d["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        for k in [
            "orgId",
            "org_id",
            "tenantId",
            "tenant_id",
            "actorId",
            "actor_id",
            "company_id",
            "trusted",
        ] {
            assert!(schema["properties"].get(k).is_none());
        }
    }
    let now = 1_800_000_000;
    let mut s = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut s).await?;
    let mut placements: Vec<Placement> =
        serde_json::from_str(include_str!("../../tests/fixtures/flexcrm/placements.json"))?;
    let p = &mut placements[0];
    let actor = &mut p.principals[0];
    actor.persona = PersonaId::ExternalAuditor.as_str().into();
    actor.role = "auditor".into();
    s.authz.grant_role(
        UserRoleAssignment {
            id: "sibling-auditor".into(),
            org_id: p.org_id.clone(),
            user_id: actor.actor_id.to_string(),
            role_id: PersonaId::ExternalAuditor.builtin_role_key().into(),
            valid_from_secs: now - 60,
            valid_to_secs: Some(now + 60),
            granted_by: "owner".into(),
            grant_reason: "review".into(),
        },
        SodGovernanceMode::SoloFasttrack,
    )?;
    s.configure_sibling_sqlite(host.clone(), placements).await?;
    s.set_clock_override_epoch_secs(Some(now));
    s.sibling_verifying_keys = sibling_test_token(now, now + 45, |_| {}).1;
    let app = build_router(Arc::new(s));
    let rpc = async |method: &str, name: &str, args: Value| -> Result<(u16, Value), Error> {
        let (token, _) = sibling_test_token(now, now + 45, |c| {
            c["jti"] = json!(aifina_core::SessionId::generate());
            c["active_role_id"] = json!("auditor")
        });
        let body =
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"name":name,"arguments":args}});
        let req = Request::post("/mcp/v1")
            .header("X-Flex-Sibling-Token", token)
            .header("MCP-Protocol-Version", stateless_handler::CURRENT)
            .header("Mcp-Method", method)
            .header("Mcp-Name", name)
            .header("Content-Type", "application/json")
            .body(Body::from(canonicalize_jcs_bytes(&body)?))?;
        let (parts, body) = app.clone().oneshot(req).await?.into_parts();
        Ok((
            parts.status.as_u16(),
            serde_json::from_slice(&to_bytes(body, 65536).await?)?,
        ))
    };
    let (status, page) = rpc("tools/list", "-", json!({})).await?;
    assert_eq!(status, 200, "{page}");
    let list = page["result"]["tools"].as_array().ok_or("missing tools")?;
    assert_eq!(list.len(), 3);
    for d in &descriptors[..3] {
        assert!(list.contains(d));
    }
    let args = json!({"dealUuid":"01963a80-7c10-7000-8000-0000000000da"});
    let (status, out) = rpc(
        "tools/call",
        descriptors[0]["name"].as_str().unwrap(),
        args.clone(),
    )
    .await?;
    assert_eq!(status, 200, "{out}");
    let result: Value = serde_json::from_str(
        out["result"]["content"][0]["text"]
            .as_str()
            .ok_or("missing settlement")?,
    )?;
    assert_eq!(result, json!({"invoices":[],"paymentEvents":[]}));
    for n in [
        descriptors[3]["name"].as_str().unwrap(),
        descriptors[4]["name"].as_str().unwrap(),
        descriptors[5]["name"].as_str().unwrap(),
        "aifina.query",
    ] {
        let (status, p) = rpc("tools/call", n, args.clone()).await?;
        assert_eq!(status, 403, "{p}");
        assert!(p["hint"].is_string());
    }
    assert_eq!(
        rpc("tools/call", "undeclared", json!({})).await?.1["error"]["code"],
        -32601
    );
    let tx = host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?
            .query_row("SELECT count(*) FROM doc_draft_entry", [], |r| r
                .get::<_, i64>(0))?,
        0
    );
    Ok(())
}
