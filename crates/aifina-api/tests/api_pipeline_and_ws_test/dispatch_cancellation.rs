use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_dispatch_after_commit_cannot_duplicate_write() -> Result<(), String> {
    struct CommitThenHangCommandBus {
        committed_effects: Arc<AtomicU64>,
        committed_notify: Arc<tokio::sync::Notify>,
    }

    impl CommandBus for CommitThenHangCommandBus {
        fn dispatch<'a>(
            &'a self,
            _ctx: &'a TenantCtx,
            cmd: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            let committed_effects = Arc::clone(&self.committed_effects);
            let committed_notify = Arc::clone(&self.committed_notify);
            Box::pin(async move {
                // Simulate financial write committing BEFORE handler cancellation!
                committed_effects.fetch_add(1, Ordering::SeqCst);
                committed_notify.notify_one();
                tokio::time::sleep(Duration::from_secs(5)).await;
                Ok(CommandReceipt {
                    cmd_receipt_id: CommandReceiptId::generate(),
                    status_code: 201,
                    data: cmd.payload,
                    idempotency_replayed: false,
                })
            })
        }
    }

    let committed_effects = Arc::new(AtomicU64::new(0));
    let committed_notify = Arc::new(tokio::sync::Notify::new());
    let mut state_inner = ApiState::new(
        ApiConfig {
            enable_migrations: false,
            request_deadline_ms: 80,
            lease_ttl_secs: Some(5),
            ..ApiConfig::default()
        },
        CancellationToken::new(),
    );
    state_inner.command_bus = Arc::new(CommitThenHangCommandBus {
        committed_effects: Arc::clone(&committed_effects),
        committed_notify: Arc::clone(&committed_notify),
    });

    let tenant_id = TenantId::parse("ten_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let org_id = OrgId::parse("org_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let actor_id = ActorId::parse("usr_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let session_id =
        SessionId::parse("ses_01J00000000000000000000001").map_err(|e| e.to_string())?;
    let state = Arc::new(state_inner);
    state.set_clock_override_epoch_secs(Some(1_775_300_000));
    state
        .authz
        .grant_role(
            UserRoleAssignment {
                id: "asn_cancel_test".to_owned(),
                org_id: org_id.clone(),
                user_id: actor_id.to_string(),
                role_id: "builtin.chief_accountant".to_owned(),
                valid_from_secs: 0,
                valid_to_secs: None,
                granted_by: "usr_root".to_owned(),
                grant_reason: "pipeline_test".to_owned(),
            },
            SodGovernanceMode::SoloFasttrack,
        )
        .map_err(|e| e.to_string())?;
    crate::jwt_harness::on(&state).reg(
        "tok_cancel_test",
        BearerSession {
            tenant_id,
            org_id,
            actor_id,
            actor_kind: ActorKind::Human,
            session_id,
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = crate::jwt_harness::router(Arc::clone(&state));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let body = serde_json::to_vec(&json!({
        "bookCode": "RSBU",
        "economicDate": "2026-04-03",
        "totalDebit": { "minor": "750000", "currency": "RUB" },
        "totalCredit": { "minor": "750000", "currency": "RUB" }
    }))
    .map_err(|e| e.to_string())?;

    // 1. Initial call commits inside CommandBus, then Barrier 2 deadline cancels handler -> 504!
    let (st1, _, b1) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        body.clone(),
    )
    .await?;
    assert_eq!(
        st1,
        StatusCode::GATEWAY_TIMEOUT,
        "expected 504 on post-commit cancellation, got {}: {}",
        st1,
        String::from_utf8_lossy(&b1)
    );
    assert_eq!(committed_effects.load(Ordering::SeqCst), 1);
    assert_eq!(state.active_tx_count.load(Ordering::Acquire), 0);

    // 2. Immediate retry MUST NOT re-dispatch (returns 409 Ambiguous / InProgress)!
    let (st2, _, b2) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        body.clone(),
    )
    .await?;
    assert_eq!(st2, StatusCode::CONFLICT);
    assert_eq!(
        serde_json::from_slice::<Value>(&b2).map_err(|e| e.to_string())?["code"],
        json!("aifina.idempotency.command_in_progress")
    );
    assert_eq!(committed_effects.load(Ordering::SeqCst), 1);

    // 3. Even far past lease TTL (+300s), retry MUST STILL NOT duplicate the financial write!
    state.set_clock_override_epoch_secs(Some(1_775_300_300));
    let (st3, _, _) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        body,
    )
    .await?;
    assert_eq!(st3, StatusCode::CONFLICT);
    assert_eq!(
        committed_effects.load(Ordering::SeqCst),
        1,
        "cancelled post-commit dispatch must NEVER be re-dispatched after TTL expiry"
    );

    // 4. Reusing key with a different payload still detects fingerprint mismatch (claim preserved).
    let (st4, _, b4) = http_request(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("Authorization", "Bearer tok_cancel_test"),
            ("Content-Type", "application/json"),
            ("Idempotency-Key", "idem-r3-b1-cancel-001"),
        ],
        br#"{"bookCode":"IFRS","totalDebit":{"minor":"999","currency":"RUB"}}"#.to_vec(),
    )
    .await?;
    assert_eq!(st4, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        serde_json::from_slice::<Value>(&b4).map_err(|e| e.to_string())?["code"],
        json!("aifina.idempotency.fingerprint_mismatch")
    );
    Ok(())
}
