//! Exercise the HTTP compatibility counter in a dedicated process.
#[path = "support/jwt_harness.rs"]
mod jwt_harness;
use aifina_api::{
    ApiConfig, ApiState, BearerSession,
    mcp::legacy_2025_11_25_shim::mcp_legacy_2025_11_25_calls_total as calls,
};
use aifina_core::{
    ActorId, ActorKind, ProblemDetails, SessionId, TenantCtx, canonicalize_jcs_bytes,
};
use aifina_ports::{BoxFuture, CommandBus, CommandEnvelope, CommandReceipt};
use axum::{
    body::Body,
    http::{HeaderMap, Request},
};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tower::ServiceExt;

struct ObservedWrites {
    count: AtomicUsize,
    bus: Arc<dyn CommandBus>,
}

impl CommandBus for ObservedWrites {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        self.count.fetch_add(1, Ordering::Relaxed);
        self.bus.dispatch(ctx, cmd)
    }
}

const LEGACY: &str = "2025-11-25";
const SUNSET: i64 = 1_816_732_800;

#[tokio::test]
async fn mcp_stateless_pipeline() -> Result<(), Box<dyn std::error::Error>> {
    let mut state = ApiState::new(ApiConfig::default(), Default::default());
    let writes = Arc::new(ObservedWrites {
        count: AtomicUsize::new(0),
        bus: state.command_bus,
    });
    state.command_bus = writes.clone();
    state.set_clock_override_epoch_secs(Some(SUNSET - 1));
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
    crate::jwt_harness::on(&state).reg(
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
    let state = Arc::new(state);
    let app = crate::jwt_harness::router(Arc::clone(&state));
    let call = async |id: u32,
                      verb: &str,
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
        let params = match method {
            "tools/call" => json!({"name":"forbidden"}),
            "initialize" => {
                json!({"protocolVersion":version,"capabilities":{},"clientInfo":{"name":"client","version":"1"}})
            }
            _ => json!({}),
        };
        let req = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let (parts, body) = app
            .clone()
            .oneshot(b.body(Body::from(canonicalize_jcs_bytes(&req)?))?)
            .await?
            .into_parts();
        let bytes = body.collect().await?.to_bytes();
        let value: Value = serde_json::from_slice(&bytes)?;
        if method == "initialize" && parts.status == 200 {
            let expected = json!({"jsonrpc":"2.0","id":id,"result":{
                "protocolVersion":"2025-11-25","stateless":true,
                "capabilities":{"tools":{"listChanged":false},"resources":{"subscribe":false}},
                "serverInfo":{"name":"aifina-mcp","version":"2.0.0"}
            }});
            assert_eq!(bytes.as_ref(), canonicalize_jcs_bytes(&expected)?);
        }
        assert!(!parts.headers.contains_key("mcp-session-id"));
        assert!(!parts.headers.contains_key("set-cookie"));
        Ok((parts.status.as_u16(), parts.headers, value))
    };
    let v = "2026-07-28";
    for (verb, extra) in [
        ("GET", None),
        ("DELETE", None),
        ("POST", Some(("Mcp-Session-Id", "x"))),
    ] {
        let (s, h, b) = call(9, verb, v, "ping", "ping", "-", extra).await?;
        assert_eq!(s, 405);
        assert_eq!(h["allow"], "POST");
        assert_eq!(h["content-type"], "application/problem+json; charset=utf-8");
        assert_eq!(b["status"], 405);
        assert_eq!(b["code"], "aifina.http.method_not_allowed");
        assert_eq!(b["hint"], "Send POST without Mcp-Session-Id.");
    }
    let (s, _, b) = call(
        9,
        "POST",
        v,
        "ping",
        "ping",
        "-",
        Some(("Origin", "https://foreign.invalid")),
    )
    .await?;
    assert_eq!(s, 403);
    assert_eq!(b["status"], 403);
    assert_eq!(b["code"], "aifina.auth.permission_denied");
    for (version, mirror, name, code) in [
        (v, "tools/list", "forbidden", -32020),
        (v, "tools/call", "different", -32020),
        ("unsupported", "tools/call", "forbidden", -32022),
    ] {
        let (s, _, b) = call(9, "POST", version, "tools/call", mirror, name, None).await?;
        assert_eq!((s, &b["error"]["code"]), (400, &json!(code)), "{b}");
    }
    let (s, _, b) = call(
        9,
        "POST",
        v,
        "server/discover",
        "server/discover",
        "-",
        None,
    )
    .await?;
    assert_eq!(s, 200, "{b}");
    assert_eq!(b["result"]["protocolVersion"], v);
    assert!(
        b["result"]["catalogMerkleRoot"]
            .as_str()
            .is_some_and(|s| s.starts_with("sha256:") && s.len() == 71)
    );
    assert_eq!(
        b["result"]["supportedVersions"],
        json!(["2026-07-28", "2025-11-25"])
    );
    let before = calls();
    for id in 1..=1000 {
        let (s, _, b) = call(id, "POST", LEGACY, "initialize", "initialize", "-", None).await?;
        assert_eq!(s, 200, "{b}");
    }
    assert_eq!(calls() - before, 1000);
    state.set_clock_override_epoch_secs(Some(SUNSET));
    let (s, _, b) = call(1001, "POST", LEGACY, "initialize", "initialize", "-", None).await?;
    assert_eq!(s, 400);
    assert_eq!(
        b["error"],
        json!({"code":-32022,"message":"UnsupportedProtocolVersion"})
    );
    assert_eq!(calls() - before, 1000);
    let (s, _, b) = call(
        1002,
        "POST",
        v,
        "server/discover",
        "server/discover",
        "-",
        None,
    )
    .await?;
    assert_eq!(s, 200);
    assert_eq!(b["result"]["supportedVersions"], json!(["2026-07-28"]));
    state.set_clock_override_epoch_secs(Some(SUNSET - 1));
    let m = "notifications/initialized";
    let (s, _, b) = call(1003, "POST", LEGACY, m, m, "-", None).await?;
    assert_eq!(s, 200);
    assert_eq!(b["result"]["protocolVersion"], LEGACY);
    assert_eq!(calls() - before, 1001);
    assert_eq!(writes.count.load(Ordering::Relaxed), 0);
    Ok(())
}

#[test]
fn utf16_keyset_includes_cursor_in_the_canonical_limit() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_api::mcp::pagination::{PageError, SafePageBuilder};
    let builder = SafePageBuilder::new(&[2; 32], b"authorized")?;
    // Empty payloads, two tuples, envelope and cursor: 50 UTF-8 bytes + 6 key + dot + 43 MAC.
    for size in [786_431, 786_432, 786_433] {
        let rows = [
            ("\u{e000}", "ç".repeat(220_000)),
            ("😀", "x".repeat(size - 200_100)),
            ("é", "z".repeat(700_000)),
            ("界", "y".repeat(200_000)),
        ];
        let mut token = None;
        let mut seen = vec![];
        let mut lengths = vec![];
        loop {
            let page = builder.build(&rows, |r| r.0, token.as_deref())?;
            let bytes = canonicalize_jcs_bytes(&page)?.len();
            assert!(bytes <= 786_432);
            assert!(!page.tools.is_empty());
            lengths.push(bytes);
            seen.extend(page.tools.iter().map(|r| r.0));
            assert!(seen.len() <= 4);
            token = page.next_cursor;
            if token.is_none() {
                break;
            }
            if seen.len() == 1 {
                let dup = [("é", "a"), ("😀", "b"), ("é", "c")];
                assert!(matches!(
                    builder.build(&dup, |r| r.0, token.as_deref()),
                    Err(PageError::DuplicateKey)
                ));
            }
        }
        assert_eq!(seen, ["é", "界", "😀", "\u{e000}"]);
        if size <= 786_432 {
            assert_eq!(lengths.len(), 3);
            assert_eq!(lengths[1], size);
        } else {
            assert_eq!(lengths.len(), 4);
            assert_eq!(lengths[2], 586_422);
        }
    }
    // One descriptor alone fits without a cursor, but would need 786433 bytes with it.
    let rows = [("😀", "x".repeat(786_344)), ("\u{e000}", "y".repeat(100))];
    assert!(matches!(
        builder.build(&rows, |r| r.0, None),
        Err(PageError::TooLarge(786_432))
    ));
    Ok(())
}
