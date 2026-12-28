use super::*;

pub(super) async fn assert_serialization_failures(
    srv: &http_server::TestServer,
) -> Result<(), String> {
    // --- Major 8: JCS serialization failure MUST return HTTP 500 + application/problem+json ---
    let bad_resp = jcs_json_response(
        StatusCode::OK,
        &json!({"unsafeInt": 9_007_199_254_740_992u64}),
        &[],
    );
    assert_eq!(
        bad_resp.status(),
        StatusCode::INTERNAL_SERVER_ERROR,
        "JCS serialization failure must NOT preserve HTTP 200"
    );
    assert_eq!(
        bad_resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/problem+json; charset=utf-8")
    );
    let bad_body = bad_resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let bad_json: Value = serde_json::from_slice(&bad_body).map_err(|e| e.to_string())?;
    assert_eq!(bad_json["status"], json!(500));
    assert_eq!(bad_json["code"], json!("aifina.infra.upstream_unavailable"));

    // End-to-end handler returning an out-of-range integer via SemanticQuery -> HTTP 500 Problem Details!
    struct UnsafeIntSemanticQuery;
    impl SemanticQuery for UnsafeIntSemanticQuery {
        fn execute<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            _query: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                Ok(QueryPage {
                    data: json!({"overflow": 9_007_199_254_740_992u64}),
                    next_cursor: None,
                })
            })
        }
    }
    let mut bad_state_inner = ApiState::new(ApiConfig::default(), CancellationToken::new());
    bad_state_inner.semantic_query = Arc::new(UnsafeIntSemanticQuery);
    let bad_state = Arc::new(bad_state_inner);
    bad_state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_bad_query".to_owned(),
                org_id: srv.org_id.clone(),
                user_id: srv.actor_id.to_string(),
                role_id: "builtin.owner".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "pipeline_test".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&bad_state).reg(
        "tok_bad_query",
        BearerSession {
            tenant_id: TenantId::parse("ten_01J00000000000000000000001")
                .map_err(|e| e.to_string())?,
            org_id: srv.org_id.clone(),
            actor_id: srv.actor_id.clone(),
            actor_kind: ActorKind::Human,
            session_id: srv.session_id.clone(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    let bad_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let bad_addr = bad_listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(bad_listener, crate::jwt_harness::router(bad_state)).await;
    });
    let (st_q500, h_q500, b_q500) = http_request(
        bad_addr,
        Method::GET,
        "/api/v1/org/current",
        &[("Authorization", "Bearer tok_bad_query")],
        Vec::new(),
    )
    .await?;
    assert_eq!(st_q500, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        h_q500.get("content-type").and_then(|v| v.to_str().ok()),
        Some("application/problem+json; charset=utf-8")
    );
    let jq500: Value = serde_json::from_slice(&b_q500).map_err(|e| e.to_string())?;
    assert_eq!(jq500["status"], json!(500));
    assert_eq!(jq500["detail"], "Internal server error");
    let correlation_id = h_q500
        .get("x-correlation-id")
        .ok_or("missing correlation header")?;
    assert_eq!(
        jq500["correlationId"],
        correlation_id.to_str().map_err(|e| e.to_string())?
    );
    Ok(())
}
