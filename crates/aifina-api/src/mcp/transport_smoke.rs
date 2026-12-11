use super::*;
use crate::{ApiConfig, BearerSession, build_router};
use aifina_core::{ActorId, SessionId, canonicalize_jcs_bytes};
use axum::http::{HeaderMap, Request};
use http_body_util::BodyExt;
use tower::ServiceExt;

#[tokio::test]
async fn mcp_stateless_pipeline() -> Result<(), Box<dyn std::error::Error>> {
    let state = ApiState::new(ApiConfig::default(), Default::default());
    state.set_clock_override_epoch_secs(Some(1_800_000_000));
    let actor = ActorId::generate();
    state.authz.grant_role(
        aifina_authz::UserRoleAssignment {
            id: SessionId::generate().to_string(),
            org_id: state.default_org_id.clone(),
            user_id: actor.to_string(),
            role_id: aifina_authz::PersonaId::Owner.builtin_role_key().into(),
            valid_from_secs: 0,
            valid_to_secs: None,
            granted_by: "test-host".into(),
            grant_reason: "MCP admission".into(),
        },
        aifina_authz::SodGovernanceMode::SoloFasttrack,
    )?;
    state.register_bearer_session(
        "mcp-smoke",
        BearerSession {
            tenant_id: state.default_tenant_id.clone(),
            org_id: state.default_org_id.clone(),
            actor_id: actor,
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "owner".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".into(),
            read_sensitive: true,
        },
    );
    let app = build_router(Arc::new(state));
    let call = async |verb: &str,
                      version: &str,
                      method: &str,
                      mirror: &str,
                      name: &str,
                      extra: Option<(&str, &str)>|
           -> Result<(u16, HeaderMap, Value), Box<dyn std::error::Error>> {
        let mut b = Request::builder()
            .method(verb)
            .uri("/mcp/v1")
            .header("Authorization", "Bearer mcp-smoke")
            .header("Content-Type", "application/json")
            .header("MCP-Protocol-Version", version)
            .header("Mcp-Method", mirror)
            .header("Mcp-Name", name);
        if let Some((k, v)) = extra {
            b = b.header(k, v);
        }
        let req = json!({"jsonrpc":"2.0","id":9,"method":method,"params":{"name":"forbidden"}});
        let (parts, body) = app
            .clone()
            .oneshot(b.body(Body::from(canonicalize_jcs_bytes(&req)?))?)
            .await?
            .into_parts();
        let bytes = body.collect().await?.to_bytes();
        let value: Value = serde_json::from_slice(&bytes)?;
        assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&value)?);
        assert!(!parts.headers.contains_key("mcp-session-id"));
        Ok((parts.status.as_u16(), parts.headers, value))
    };
    let v = stateless_handler::CURRENT;
    for (verb, extra) in [
        ("GET", None),
        ("DELETE", None),
        ("POST", Some(("Mcp-Session-Id", "x"))),
    ] {
        let (s, h, b) = call(verb, v, "ping", "ping", "-", extra).await?;
        assert_eq!(s, 405);
        assert_eq!(h["allow"], "POST");
        assert!(b["hint"].is_string());
    }
    assert_eq!(
        call(
            "POST",
            v,
            "ping",
            "ping",
            "-",
            Some(("Origin", "https://foreign.invalid"))
        )
        .await?
        .0,
        403
    );
    for (version, mirror, name, code) in [
        (v, "tools/list", "forbidden", -32020),
        (v, "tools/call", "different", -32020),
        ("unsupported", "tools/call", "forbidden", -32022),
    ] {
        let (s, _, b) = call("POST", version, "tools/call", mirror, name, None).await?;
        assert_eq!((s, &b["error"]["code"]), (400, &json!(code)), "{b}");
    }
    let (s, _, b) = call("POST", v, "server/discover", "server/discover", "-", None).await?;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["result"]["protocolVersion"], v);
    assert!(
        b["result"]["catalogMerkleRoot"]
            .as_str()
            .is_some_and(|s| s.starts_with("sha256:") && s.len() == 71)
    );
    for m in ["initialize", "notifications/initialized"] {
        let (s, _, b) = call("POST", stateless_handler::LEGACY, m, m, "-", None).await?;
        assert_eq!(s, 200, "{b}");
        assert_eq!(b["result"]["protocolVersion"], stateless_handler::LEGACY);
    }
    Ok(())
}

#[test]
fn legal_evidence_catalog_validates_dates_and_party_scope() -> Result<(), Box<dyn std::error::Error>>
{
    let catalog = catalog::ToolCatalog::canonical()?;
    let search = catalog
        .get("aifina_skd_close_search_legal_rag_r0")
        .ok_or("missing 124")?;
    assert_eq!(search.ability, "tax.register.read");
    for q in [
        json!({"query":"act"}),
        json!({"query":"act","economic_date":"2026-02-29"}),
        json!({"query":"act","economic_date":"2026-03-01","knowledge_date":"tomorrow"}),
    ] {
        assert!(search.validate_arguments(&q).is_err());
    }
    for name in [
        "aifina_edo_check_counterparty_54_1",
        "aifina_federation_check_counterparty_compliance_54_1",
    ] {
        let t = catalog.get(name).ok_or("missing counterparty tool")?;
        assert!(t.annotations.read_only_hint);
        assert_eq!(t.ability, "org.party.read");
        assert!(
            t.validate_arguments(&json!({"party_id":aifina_core::OrgId::generate()}))
                .is_err()
        );
    }
    Ok(())
}
