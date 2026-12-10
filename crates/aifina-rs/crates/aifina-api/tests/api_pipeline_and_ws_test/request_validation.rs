use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn test_negative_barriers_chunked_4mib_json_boundary_mcp_ai_seams_and_openapi()
-> Result<(), String> {
    let srv = spawn_test_server(ApiConfig::default()).await?;
    let auth = format!("Bearer {}", srv.human_token);
    let ai_auth = format!("Bearer {}", srv.ai_token);

    // 1. Chunked 4 MiB + 1 body (no Content-Length!) -> 413 Payload Too Large!
    {
        let stream = TcpStream::connect(srv.addr)
            .await
            .map_err(|e| e.to_string())?;
        let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            let _ = conn.await;
        });
        let chunks = vec![
            Ok::<_, std::convert::Infallible>(Frame::data(Bytes::from(vec![
                b'a';
                2 * 1024 * 1024
            ]))),
            Ok(Frame::data(Bytes::from(vec![b'b'; 2 * 1024 * 1024 + 1]))),
        ];
        let body = StreamBody::new(futures_util::stream::iter(chunks));
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "http://{}/api/v1/ledger/manual-operations",
                srv.addr
            ))
            .header("Host", srv.addr.to_string())
            .header("Authorization", &auth)
            .header("Content-Type", "application/json")
            .header("Idempotency-Key", "idem-4mib-chunked")
            .body(body)
            .map_err(|e| e.to_string())?;
        let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
        assert_eq!(resp.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }

    // 2. Float literal -> 400; lone surrogate -> 400; unsafe int 9007199254740992 -> 422;
    //    deeply nested orgId -> 400; query ?org_id= -> 400!
    let (st_flt, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-float"),
        ],
        br#"{"amount":100.50}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_flt, StatusCode::BAD_REQUEST);

    let (st_sur, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-sur"),
        ],
        br#"{"bad":"\ud800"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_sur, StatusCode::BAD_REQUEST);

    let (st_int53, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-int53"),
        ],
        br#"{"badInt":9007199254740992}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_int53, StatusCode::UNPROCESSABLE_ENTITY);

    let (st_deep_org, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-neg-boundary"),
        ],
        br#"{"nested":{"items":[{"orgId":"org_01J00000000000000000000099"}]}}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_deep_org, StatusCode::BAD_REQUEST);

    let (st_q_org, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/org/current?org_id=org_01J00000000000000000000099",
        &[("Authorization", &auth)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_q_org, StatusCode::BAD_REQUEST);

    // 3. MCP /mcp/v1: GET & DELETE -> 405 + Allow: POST; POST initialize -> 200!
    for m in [Method::GET, Method::DELETE] {
        let (st_m, h_m, _) = http_request(
            srv.addr,
            m,
            "/mcp/v1",
            &[("Authorization", &auth)],
            Vec::new(),
        )
        .await?;
        assert_eq!(st_m, StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(h_m.get("allow").and_then(|v| v.to_str().ok()), Some("POST"));
    }
    let (st_mcp, _, b_mcp) = http_request(
        srv.addr,
        Method::POST,
        "/mcp/v1",
        &[
            ("Authorization", &auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-mcp-init-001"),
            ("MCP-Protocol-Version", "2025-11-25"),
            ("Mcp-Method", "initialize"),
            ("Mcp-Name", "-"),
        ],
        br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_mcp, StatusCode::OK);
    let j_mcp: Value = serde_json::from_slice(&b_mcp).map_err(|e| e.to_string())?;
    assert_eq!(j_mcp["jsonrpc"], json!("2.0"));
    assert!(j_mcp["result"]["serverInfo"]["name"].is_string());

    // 4. actor_kind = Ai calling ai_forbidden endpoint -> 403 aifina.auth.ai_execution_forbidden!
    let (st_ai, _, b_ai) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/bank/payment-orders/pay_01J00000000000000000000001/push-draft",
        &[
            ("Authorization", &ai_auth),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-ai-forbid-001"),
        ],
        br#"{"confirm":true}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_ai, StatusCode::FORBIDDEN);
    let j_ai: Value = serde_json::from_slice(&b_ai).map_err(|e| e.to_string())?;
    assert_eq!(j_ai["code"], json!("aifina.auth.ai_execution_forbidden"));

    // 5. X-Flex-Sibling-Token (Ed25519 JWS <= 45s + JTI replay + policy_epoch)
    let now = 1_775_100_000i64;
    srv.state.set_clock_override_epoch_secs(Some(now));
    let claims = SiblingJwsClaims {
        iss: "urn:axioma:flexcrm".to_owned(),
        aud: "urn:axioma:aifina".to_owned(),
        account_id: "ten_01J00000000000000000000001".to_owned(),
        company_id: srv.org_id.to_string(),
        subject_id: srv.actor_id.to_string(),
        actor_kind: "human".to_owned(),
        active_role_id: "role_chief_accountant".to_owned(),
        crm_policy_epoch: 1,
        aifina_policy_epoch: 1,
        jti: "jti-unique-001".to_owned(),
        iat: now,
        exp: now + 30,
    };
    let good_jws = sign_sibling_jws(&srv.sibling_sk, &claims)?;
    let (st_sib_ok, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/01963a80-7c10-7000-8000-0000000000da/invoices",
        &[("X-Flex-Sibling-Token", &good_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_sib_ok, StatusCode::OK);

    // Replaying exact same JTI -> rejected (401)!
    let (st_sib_rep, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/01963a80-7c10-7000-8000-0000000000da/invoices",
        &[("X-Flex-Sibling-Token", &good_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_sib_rep, StatusCode::UNAUTHORIZED);

    // Stale aifina_policy_epoch -> rejected (409 Conflict)!
    let mut stale_epoch = claims.clone();
    stale_epoch.jti = "jti-stale-epoch".to_owned();
    stale_epoch.aifina_policy_epoch = 999;
    let stale_jws = sign_sibling_jws(&srv.sibling_sk, &stale_epoch)?;
    let (st_stale, _, b_stale) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/01963a80-7c10-7000-8000-0000000000da/invoices",
        &[("X-Flex-Sibling-Token", &stale_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_stale, StatusCode::CONFLICT);
    let j_stale: Value = serde_json::from_slice(&b_stale).map_err(|e| e.to_string())?;
    assert_eq!(j_stale["code"], json!("aifina.auth.policy_epoch_stale"));

    // TTL > 45s -> rejected (401)!
    let mut long_ttl = claims.clone();
    long_ttl.jti = "jti-long-ttl".to_owned();
    long_ttl.exp = now + 60;
    let bad_ttl_jws = sign_sibling_jws(&srv.sibling_sk, &long_ttl)?;
    let (st_ttl, _, _) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/seams/flexcrm/deals/01963a80-7c10-7000-8000-0000000000da/invoices",
        &[("X-Flex-Sibling-Token", &bad_ttl_jws)],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_ttl, StatusCode::UNAUTHORIZED);

    // 6. X-Axioma-Wire-Signature over RFC 8785 JCS on /api/v1/seams/finbridge/wakeup
    let wire_payload = json!({"cursorSeq": "10450", "installationRef": "inst_1"});
    let wire_jcs = canonicalize_jcs_bytes(&wire_payload).map_err(|e| e.to_string())?;
    // The test server runs on the fixed clock `now`.
    let wire_now = now;
    let wire_hdr = aifina_api::WireSignatureInput {
        method: "POST",
        target: "/api/v1/seams/finbridge/wakeup",
        timestamp_secs: wire_now,
        nonce: "wire-nonce-0123456789ab",
        jcs_body: &wire_jcs,
    }
    .header_value("wire-kid-1", &srv.wire_sk);
    let (st_wire_unbound, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/seams/finbridge/wakeup",
        &[
            ("Content-Type", "application/json"),
            ("X-Axioma-Wire-Signature", &wire_hdr),
            ("Idempotency-Key", "idem-wire-wakeup-001"),
        ],
        // A valid frame alone cannot admit an unprovisioned subscription.
        br#"{"installationRef":"inst_1","cursorSeq":"10450"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_wire_unbound, StatusCode::FORBIDDEN);

    // Replaying the identical signed request (new Idempotency-Key) is rejected.
    let (st_wire_replay, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/seams/finbridge/wakeup",
        &[
            ("Content-Type", "application/json"),
            ("X-Axioma-Wire-Signature", &wire_hdr),
            ("Idempotency-Key", "idem-wire-wakeup-replay"),
        ],
        br#"{"installationRef":"inst_1","cursorSeq":"10450"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_wire_replay, StatusCode::UNAUTHORIZED);

    let (st_wire_bad, _, _) = http_request(
        srv.addr,
        Method::POST,
        "/api/v1/seams/finbridge/wakeup",
        &[
            ("Content-Type", "application/json"),
            ("X-Axioma-Wire-Signature", &wire_hdr),
            ("Idempotency-Key", "idem-wire-wakeup-002"),
        ],
        br#"{"installationRef":"inst_1","cursorSeq":"99999"}"#.to_vec(),
    )
    .await?;
    assert_eq!(st_wire_bad, StatusCode::UNAUTHORIZED);

    // 7. GET /api/v1/openapi.json matches committed contracts/openapi/aifina-v1.openapi.json byte-for-byte!
    let (st_oa, _, oa_bytes) = http_request(
        srv.addr,
        Method::GET,
        "/api/v1/openapi.json",
        &[],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_oa, StatusCode::OK);
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let committed =
        std::fs::read_to_string(repo_root.join("contracts/openapi/aifina-v1.openapi.json"))
            .map_err(|e| e.to_string())?;
    assert_eq!(
        String::from_utf8_lossy(&oa_bytes).trim(),
        committed.trim(),
        "live /api/v1/openapi.json must match committed contracts/openapi/aifina-v1.openapi.json"
    );
    Ok(())
}
