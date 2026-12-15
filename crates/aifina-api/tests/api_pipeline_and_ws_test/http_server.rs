use super::*;
#[path = "../support/sibling_host.rs"]
mod sibling_host;

struct CountingCommandBus {
    dispatches: Arc<AtomicU64>,
    last_payload: Arc<std::sync::Mutex<Value>>,
}

impl CommandBus for CountingCommandBus {
    fn dispatch<'a>(
        &'a self,
        _ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let dispatches = Arc::clone(&self.dispatches);
        Box::pin(async move {
            dispatches.fetch_add(1, Ordering::SeqCst);
            self.last_payload
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone_from(&cmd.payload);
            Ok(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            })
        })
    }
}

pub(super) struct TestServer {
    _sibling_dir: tempfile::TempDir,
    pub(super) addr: SocketAddr,
    pub(super) state: Arc<ApiState>,
    pub(super) command_dispatches: Arc<AtomicU64>,
    pub(super) last_payload: Arc<std::sync::Mutex<Value>>,
    pub(super) human_token: String,
    pub(super) ai_token: String,
    pub(super) service_token: String,
    pub(super) org_id: OrgId,
    pub(super) actor_id: ActorId,
    pub(super) session_id: SessionId,
    pub(super) sibling_sk: SigningKey,
    pub(super) wire_sk: SigningKey,
}

pub(super) async fn spawn_test_server(mut config: ApiConfig) -> Result<TestServer, String> {
    config.enable_migrations = false;
    let shutdown = CancellationToken::new();
    let mut state_inner = ApiState::new(config, shutdown);
    let command_dispatches = Arc::new(AtomicU64::new(0));
    let last_payload = Arc::new(std::sync::Mutex::new(Value::Null));
    state_inner.command_bus = Arc::new(CountingCommandBus {
        last_payload: Arc::clone(&last_payload),
        dispatches: Arc::clone(&command_dispatches),
    });

    let sibling_sk = SigningKey::from_bytes(&[0x11u8; 32]);
    let wire_sk = SigningKey::from_bytes(&[0x22u8; 32]);
    state_inner
        .sibling_verifying_keys
        .insert("sib-kid-1".to_owned(), sibling_sk.verifying_key());

    let tenant_id = TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let actor_id = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let ai_actor_id =
        ActorId::parse("usr_01J00000000000000000000002").map_err(|e| e.to_string())?;
    let svc_actor_id =
        ActorId::parse("usr_01J00000000000000000000003").map_err(|e| e.to_string())?;
    let session_id =
        SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let svc_session_id =
        SessionId::parse("ses_01J00000000000000000000003").map_err(|e| e.to_string())?;

    state_inner.default_tenant_id = tenant_id.clone();
    state_inner.default_org_id = org_id.clone();
    let wire_tenant = state_inner.default_tenant_id.clone();
    let wire_org = state_inner.default_org_id.clone();
    state_inner.bind_wire_key("wire-kid-1", wire_sk.verifying_key(), wire_tenant, wire_org);
    let (sibling_dir, _) = sibling_host::configure(&mut state_inner)
        .await
        .map_err(|e| e.to_string())?;
    let state = Arc::new(state_inner);

    let human_token = "tok_human_001".to_owned();
    let ai_token = "tok_ai_001".to_owned();
    let service_token = "tok_service_001".to_owned();
    for (uid, role_id) in [
        (&ai_actor_id, "builtin.accountant"),
        (&svc_actor_id, "builtin.chief_accountant"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_pipe_{uid}"),
                    org_id: org_id.clone(),
                    user_id: uid.to_string(),
                    role_id: role_id.to_owned(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "pipeline_test".to_owned(),
                },
                SodGovernanceMode::SoloFasttrack,
            )
            .map_err(|e| e.to_string())?;
    }
    crate::jwt_harness::on(&state).reg(
        &human_token,
        BearerSession {
            tenant_id: tenant_id.clone(),
            org_id: org_id.clone(),
            actor_id: actor_id.clone(),
            actor_kind: ActorKind::Human,
            session_id: session_id.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    crate::jwt_harness::on(&state).reg(
        &ai_token,
        BearerSession {
            tenant_id: tenant_id.clone(),
            org_id: org_id.clone(),
            actor_id: ai_actor_id,
            actor_kind: ActorKind::Ai,
            session_id: session_id.clone(),
            active_role_id: "primary_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );
    crate::jwt_harness::on(&state).reg(
        &service_token,
        BearerSession {
            tenant_id,
            org_id: org_id.clone(),
            actor_id: svc_actor_id,
            actor_kind: ActorKind::Service,
            session_id: svc_session_id,
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );

    let app = crate::jwt_harness::router(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    Ok(TestServer {
        _sibling_dir: sibling_dir,
        addr,
        state,
        command_dispatches,
        last_payload,
        human_token,
        ai_token,
        service_token,
        org_id,
        actor_id,
        session_id,
        sibling_sk,
        wire_sk,
    })
}

pub(super) async fn http_request(
    addr: SocketAddr,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Vec<u8>,
) -> Result<(StatusCode, hyper::HeaderMap, Vec<u8>), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let io = TokioIo::new(stream);
    let (mut sender, conn) = hyper::client::conn::http1::handshake(io)
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });

    let mut builder = Request::builder()
        .method(method)
        .uri(format!("http://{addr}{path}"))
        .header("Host", addr.to_string());
    for (k, v) in headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let resp_bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes()
        .to_vec();
    Ok((status, resp_headers, resp_bytes))
}

pub(super) fn sign_sibling_jws(
    sk: &SigningKey,
    claims: &SiblingJwsClaims,
) -> Result<String, String> {
    let hdr = SiblingJwsHeader {
        alg: "EdDSA".to_owned(),
        crv: "Ed25519".to_owned(),
        typ: "axioma.sibling+jwt".to_owned(),
        kid: "sib-kid-1".to_owned(),
    };
    let h_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&hdr).map_err(|e| e.to_string())?);
    let p_b64 = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).map_err(|e| e.to_string())?);
    let signing_input = format!("{h_b64}.{p_b64}");
    let sig = sk.sign(signing_input.as_bytes());
    let s_b64 = URL_SAFE_NO_PAD.encode(sig.to_bytes());
    Ok(format!("{signing_input}.{s_b64}"))
}
