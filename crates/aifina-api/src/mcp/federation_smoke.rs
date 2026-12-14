use super::*;
use crate::{
    build_router,
    wire::{sibling_host, sibling_test_token},
};
use aifina_authz::{PersonaId, SodGovernanceMode, UserRoleAssignment};
use aifina_bridges::sibling::Placement;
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
        include_bytes!("../../../../contracts/seams/sibling_pinned_mcp_tools.jcs.json").as_slice()
    );
    if let Some(path) = std::env::var_os("AIFINA_EXTERNAL_MCP_PIN") {
        assert_eq!(std::fs::read(path)?, canonicalize_jcs_bytes(&descriptors)?);
    }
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
    for auditor in [true, false] {
        exercise(&descriptors, auditor).await?;
    }
    Ok(())
}

async fn exercise(descriptors: &[Value], auditor: bool) -> Result<(), Error> {
    let now = 1_800_000_000;
    let mut s = ApiState::new(Default::default(), Default::default());
    let (_dir, host) = sibling_host::configure(&mut s).await?;
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch("INSERT INTO party_party(id,org_id,created_at,kind,name,name_sort_key,ext,is_active,is_folder,hierarchy_path)
 VALUES('pty_01J00000000000000000000001','org_01J00000000000000000000001',1,'legal_entity','Buyer','buyer','{}',TRUE,FALSE,'/');")?;
    tx.commit()?;
    if auditor {
        let mut placements: Vec<Placement> =
            serde_json::from_str(include_str!("../../tests/fixtures/sibling/placements.json"))?;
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
    }
    s.authz.with_lock(|auth| {
        auth.direction_scopes.insert(
            (
                "org_01J00000000000000000000001".into(),
                "usr_01J00000000000000000000001".into(),
            ),
            vec!["dir_00000000000000000000000006".into()],
        );
        Ok(())
    })?;
    s.set_clock_override_epoch_secs(Some(now));
    s.sibling_verifying_keys = sibling_test_token(now, now + 45, |_| {}).1;
    let app = build_router(Arc::new(s));
    let rpc = async |method: &str, name: &str, args: Value| -> Result<(u16, Value), Error> {
        let (token, _) = sibling_test_token(now, now + 45, |c| {
            c["jti"] = json!(aifina_core::SessionId::generate());
            c["active_role_id"] = json!(if auditor {
                "auditor"
            } else {
                "role_chief_accountant"
            })
        });
        let body =
            json!({"jsonrpc":"2.0","id":1,"method":method,"params":{"name":name,"arguments":args}});
        let req = Request::post("/mcp/v1")
            .header("X-Sibling-Token", token)
            .header("Idempotency-Key", "closing-request-01")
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
    assert_eq!(list.len(), if auditor { 3 } else { 4 }, "{list:?}");
    assert_eq!(list.contains(&descriptors[5]), !auditor);
    for unavailable in &descriptors[3..5] {
        assert!(!list.contains(unavailable));
    }
    for d in &descriptors[..3] {
        assert!(list.contains(d));
    }
    let args = json!({"dealUuid":"01963a80-7c10-7000-8000-0000000000da"});
    let party = "pty_01J00000000000000000000001";
    let name = |i: usize| descriptors[i]["name"].as_str().expect("pinned name");
    let call = async |i: usize, args: Value| -> Result<Value, Error> {
        let (status, out) = rpc("tools/call", name(i), args).await?;
        assert_eq!(status, 200, "tool={} auditor={auditor} {out}", name(i));
        let result = &out["result"];
        assert_eq!(result["isError"], false);
        assert_eq!(
            result["content"][0]["text"],
            aifina_core::canonicalize_jcs_string(&result["structuredContent"])?
        );
        Ok(result["structuredContent"].clone())
    };
    for (i, input, expected) in [
        (
            0,
            args.clone(),
            json!({
                "schema_version": "aifina.federation.f01_settlement_status.v1",
                "dealUuid": args["dealUuid"],
                "orgId": "org_01J00000000000000000000001",
                "currency": "RUB",
                "settlementState": "unbilled",
                "invoicedMinor": "0", "paidMinor": "0", "outstandingMinor": "0",
                "advanceLockApplied": false, "invoices": [],
                "asOfUtc": "2027-01-15T08:00:00Z"
            }),
        ),
        (1, json!({"party_id":party}), json!({"documents":[]})),
        (
            2,
            json!({"party_id":party}),
            json!({"partyId":party,"disposition":"Incomplete"}),
        ),
    ] {
        assert_eq!(call(i, input).await?, expected);
    }
    for (i, input) in [
        (
            0,
            json!({"dealUuid":"01963a80-7c10-7000-8000-0000000000db"}),
        ),
        (1, json!({"party_id":"pty_01J00000000000000000000002"})),
    ] {
        let (status, p) = rpc("tools/call", name(i), input).await?;
        assert_eq!(status, 404, "{p}");
        assert_eq!(p["status"], 404);
        assert_eq!(p["code"], "aifina.resource.not_found");
    }
    for i in 0..6 {
        let (status, p) = rpc("tools/call", name(i), json!({"trusted":true})).await?;
        assert_eq!(
            (status, &p["code"]),
            (403, &json!("aifina.auth.permission_denied")),
            "{p}"
        );
    }
    for n in [name(3), name(4), "aifina.query"]
        .into_iter()
        .chain(auditor.then(|| name(5)))
    {
        let (status, p) = rpc("tools/call", n, args.clone()).await?;
        assert_eq!(status, 403, "{p}");
        assert_eq!(p["status"], 403);
        assert_eq!(p["code"], "aifina.auth.permission_denied", "{p}");
        assert!(p["hint"].is_string());
    }
    assert_eq!(
        rpc("tools/call", "undeclared", json!({})).await?.1["error"]["code"],
        -32601
    );
    let mut draft = None;
    if !auditor {
        for _ in 0..2 {
            let r = call(5, args.clone()).await?;
            assert_eq!(r["status"], "executed");
            let id = aifina_core::DocumentId::parse(r["draftId"].as_str().ok_or("missing draft")?)?;
            if let Some(first) = &draft {
                assert_eq!(first, &id);
            }
            draft = Some(id);
        }
    }
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM fin_journal_entry", [], |r| r
            .get::<_, i64>(0))?,
        0
    );
    let rows = db
        .prepare("SELECT id,status,revision FROM doc_draft_entry")?
        .query_map([], |r| r.try_into())?
        .collect::<rusqlite::Result<Vec<(String, String, i64)>>>()?;
    let expected: Vec<_> = draft
        .into_iter()
        .map(|id| (id.to_string(), "PENDING_CHIEF_ACCOUNTANT".into(), 1))
        .collect();
    assert_eq!(rows, expected);
    Ok(())
}
