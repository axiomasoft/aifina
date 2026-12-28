use super::*;

pub(super) struct LiveServer {
    pub(super) addr: SocketAddr,
    pub(super) state: Arc<ApiState>,
    pub(super) shutdown: CancellationToken,
    pub(super) org_id: OrgId,
    pub(super) tenant_id: TenantId,
}

pub(super) async fn boot_server() -> Result<LiveServer, String> {
    let shutdown = CancellationToken::new();
    let state = Arc::new(ApiState::new(ApiConfig::default(), shutdown.clone()));
    let org_id = OrgId::parse("org_01J00000000000000000000010").map_err(|e| e.to_string())?;
    let tenant_id = TenantId::parse("ten_01J00000000000000000000010").map_err(|e| e.to_string())?;
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = crate::jwt_harness::router(Arc::clone(&state));
    let token = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { token.cancelled().await })
            .await;
    });
    Ok(LiveServer {
        addr,
        state,
        shutdown,
        org_id,
        tenant_id,
    })
}

pub(super) async fn send_http(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value, String), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let bytes = match body {
        Some(v) => canonicalize_jcs_string(&v)
            .map_err(|e| e.to_string())?
            .into_bytes(),
        None => Vec::new(),
    };
    let mut builder = Request::builder().method(method).uri(path);
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    if !bytes.is_empty() {
        builder = builder.header("Content-Type", "application/json");
    }
    let req = builder
        .body(Full::new(Bytes::from(bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let collected = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let raw = String::from_utf8_lossy(&collected).to_string();
    let parsed = serde_json::from_str::<Value>(&raw).unwrap_or(Value::Null);
    Ok((status, parsed, raw))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn register_user(
    srv: &LiveServer,
    token: &str,
    actor_ulid: &str,
    session_ulid: &str,
    actor_kind: ActorKind,
    active_persona: &str,
    roles: &[&str],
    mode: SodGovernanceMode,
    now: i64,
) -> Result<(ActorId, SessionId), String> {
    let actor_id = ActorId::parse(actor_ulid).map_err(|e| e.to_string())?;
    let session_id = SessionId::parse(session_ulid).map_err(|e| e.to_string())?;
    for role in roles {
        srv.state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{actor_ulid}_{role}"),
                    org_id: srv.org_id.clone(),
                    user_id: actor_id.to_string(),
                    role_id: (*role).to_owned(),
                    valid_from_secs: now - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "test_seed".to_owned(),
                },
                mode,
            )
            .map_err(|e| e.to_string())?;
    }
    crate::jwt_harness::on(&srv.state).reg(
        token,
        BearerSession {
            tenant_id: srv.tenant_id.clone(),
            org_id: srv.org_id.clone(),
            actor_id: actor_id.clone(),
            actor_kind,
            session_id: session_id.clone(),
            active_role_id: active_persona.to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    Ok((actor_id, session_id))
}
