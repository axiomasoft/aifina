#[path = "receipt_replay/payroll.rs"]
mod payroll;

use super::*;

type ReplayReceiptMap = std::collections::BTreeMap<(String, String, String), CommandReceipt>;

struct IdempotentReplayTestBus {
    dispatches: Arc<std::sync::atomic::AtomicUsize>,
    receipts: Arc<std::sync::Mutex<ReplayReceiptMap>>,
}

impl CommandBus for IdempotentReplayTestBus {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        let dispatches = Arc::clone(&self.dispatches);
        let receipts = Arc::clone(&self.receipts);
        Box::pin(async move {
            let key = (
                ctx.org_id.as_str().to_owned(),
                cmd.command_key.clone(),
                cmd.idempotency_key.clone(),
            );
            let mut guard = receipts.lock().map_err(|_| {
                ProblemDetails::from_code("aifina.infra.upstream_unavailable", "lock poisoned")
            })?;
            if let Some(existing) = guard.get(&key) {
                let mut replayed = existing.clone();
                replayed.idempotency_replayed = true;
                return Ok(replayed);
            }
            dispatches.fetch_add(1, Ordering::SeqCst);
            let receipt = CommandReceipt {
                cmd_receipt_id: CommandReceiptId::generate(),
                status_code: 201,
                data: cmd.payload,
                idempotency_replayed: false,
            };
            guard.insert(key, receipt.clone());
            Ok(receipt)
        })
    }
}

#[tokio::test]
async fn receipt_replay_preserves_dual_control_and_payroll_sensitivity() -> Result<(), String> {
    let shutdown = CancellationToken::new();
    let dispatches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let state = Arc::new(ApiState::with_inner_cqrs(
        ApiConfig::default(),
        Arc::new(IdempotentReplayTestBus {
            dispatches: Arc::clone(&dispatches),
            receipts: Arc::new(std::sync::Mutex::new(std::collections::BTreeMap::new())),
        }),
        Arc::new(PiiEchoQuery),
        shutdown.clone(),
    ));

    let now = 1_776_100_000i64;
    state.set_clock_override_epoch_secs(Some(now));
    let ten_a = TenantId::parse("ten_01J00000000000000000000083").map_err(|e| e.to_string())?;
    let org_a = OrgId::parse("org_01J00000000000000000000083").map_err(|e| e.to_string())?;
    let org_thr = OrgId::parse("org_01J00000000000000000000084").map_err(|e| e.to_string())?;
    state
        .authz
        .set_governance_mode(&org_a, SodGovernanceMode::ControlledMatrix);
    state
        .authz
        .set_governance_mode(&org_thr, SodGovernanceMode::ControlledMatrix);

    let usr_owner = ActorId::parse("usr_01J00000000000000000000096").map_err(|e| e.to_string())?;
    let ses_owner =
        SessionId::parse("ses_01J00000000000000000000096").map_err(|e| e.to_string())?;
    let usr_cfo = ActorId::parse("usr_01J00000000000000000000097").map_err(|e| e.to_string())?;
    let ses_cfo = SessionId::parse("ses_01J00000000000000000000097").map_err(|e| e.to_string())?;

    grant(
        &state,
        &org_a,
        &usr_owner,
        "builtin.owner",
        None,
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;
    grant(
        &state,
        &org_a,
        &usr_owner,
        "builtin.chief_accountant",
        None,
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;
    grant(
        &state,
        &org_a,
        &usr_cfo,
        "builtin.cfo",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;
    grant(
        &state,
        &org_thr,
        &usr_owner,
        "builtin.chief_accountant",
        None,
        SodGovernanceMode::ControlledMatrix,
        now,
    )?;

    crate::jwt_harness::on(&state).reg(
        "tok_r3_owner",
        BearerSession {
            tenant_id: ten_a.clone(),
            org_id: org_a.clone(),
            actor_id: usr_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses_owner.clone(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| e.to_string())?;
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let app = crate::jwt_harness::router(Arc::clone(&state));
    let tok_srv = shutdown.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move { tok_srv.cancelled().await })
            .await;
    });

    let ctx_owner = TenantCtx {
        tenant_id: ten_a.clone(),
        org_id: org_a.clone(),
        actor_id: usr_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_owner.clone(),
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let ctx_owner_chief = TenantCtx {
        active_role_id: "chief_accountant".to_owned(),
        ..ctx_owner.clone()
    };
    let ctx_cfo = TenantCtx {
        actor_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        active_role_id: "cfo".to_owned(),
        ..ctx_owner.clone()
    };
    let ctx_thr_chief = TenantCtx {
        org_id: org_thr.clone(),
        active_role_id: "chief_accountant".to_owned(),
        ..ctx_owner.clone()
    };

    let proof_owner = HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_r3_owner".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_owner.clone());
    let proof_cfo = HumanActorProof {
        actor_user_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        proof_token: "mfa_r3_cfo".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_cfo.clone());

    // --- B3 (1): Step-A `treasury.payment_request.create` covered by org dual_control_abilities ---
    state
        .authz
        .add_dual_control_ability(&org_a, "treasury.payment_request.create");
    let before_dispatches = dispatches.load(Ordering::SeqCst);
    let err_dc = state
        .command_bus
        .dispatch(
            &ctx_owner_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-pr-init".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_b3_1",
                    "amount": { "minor": "50000", "currency": "RUB" }
                }),
            },
        )
        .await
        .err()
        .ok_or("B3: step-A payment_request.create covered by dual control must require approval")?;
    assert_eq!(err_dc.code, "aifina.auth.dual_control_required");
    assert_eq!(
        dispatches.load(Ordering::SeqCst),
        before_dispatches,
        "B3: unapproved step-A command must NEVER reach inner dispatch"
    );

    // Distinct CFO approves exact operationDigest -> retry succeeds!
    let (apr_id, op_digest) = state
        .authz
        .with_lock(|st| {
            let list = st.sod.approvals.list_for_org(&org_a);
            let apr = list
                .iter()
                .find(|a| a.resource_id == "pr_r3_b3_1")
                .ok_or_else(|| {
                    ProblemDetails::from_code("aifina.resource.not_found", "missing approval")
                })?;
            Ok((apr.approval_id.clone(), apr.operation_digest.clone()))
        })
        .map_err(|e| e.to_string())?;
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_cfo.clone()),
        state.command_bus.dispatch(
            &ctx_cfo,
            CommandEnvelope {
                command_key: "personas.approvals.decide".to_owned(),
                idempotency_key: "idem-r3-b3-pr-decide".to_owned(),
                payload: json!({
                    "approvalId": apr_id,
                    "operationDigest": op_digest,
                    "decision": "approve"
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    state
        .command_bus
        .dispatch(
            &ctx_owner_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-pr-exec".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_b3_1",
                    "amount": { "minor": "50000", "currency": "RUB" },
                    "approvalId": apr_id
                }),
            },
        )
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(dispatches.load(Ordering::SeqCst), before_dispatches + 1);

    // --- B3 (2): Step-A command covered by org monetary dual_control_thresholds ---
    state.authz.set_dual_control_threshold(&org_thr, 100_000);
    let err_thr = state
        .command_bus
        .dispatch(
            &ctx_thr_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-thr-over".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_thr_1",
                    "amount": { "minor": "150000", "currency": "RUB" }
                }),
            },
        )
        .await
        .err()
        .ok_or("B3: step-A command above dual_control_threshold must require approval")?;
    assert_eq!(err_thr.code, "aifina.auth.dual_control_required");
    // Amount at or below threshold succeeds without approval.
    state
        .command_bus
        .dispatch(
            &ctx_thr_chief,
            CommandEnvelope {
                command_key: "treasury.payment_request.create".to_owned(),
                idempotency_key: "idem-r3-b3-thr-under".to_owned(),
                payload: json!({
                    "resourceId": "pr_r3_thr_2",
                    "amount": { "minor": "100000", "currency": "RUB" }
                }),
            },
        )
        .await
        .map_err(|e| e.to_string())?;

    // --- M3: Replaying a bank-account change after first payment MUST NOT re-arm cleared latch ---
    let acct = "40702810900000008888";
    let upsert_cmd = CommandEnvelope {
        command_key: "party.bank_account.upsert".to_owned(),
        idempotency_key: "idem-r3-m3-upsert-1".to_owned(),
        payload: json!({ "bankAccount": acct }),
    };
    let r_first = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_owner.clone()),
        state
            .command_bus
            .dispatch(&ctx_owner_chief, upsert_cmd.clone()),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(!r_first.idempotency_replayed);

    // Distinct CFO approves first payment -> clears latch to Verified!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_cfo),
        state.command_bus.dispatch(
            &ctx_cfo,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-r3-m3-cfo-verify".to_owned(),
                payload: json!({
                    "resourceId": "pay_r3_m3_1",
                    "bankAccount": acct,
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    // Replay the original bank-account upsert -> idempotency_replayed == true -> latch MUST stay Verified!
    let r_replayed = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_owner.clone()),
        state.command_bus.dispatch(&ctx_owner_chief, upsert_cmd),
    )
    .await
    .map_err(|e| e.to_string())?;
    assert!(r_replayed.idempotency_replayed);
    let is_verified = state
        .authz
        .with_lock(|st| {
            Ok(matches!(
                st.sod.bank_account_latch(&org_a, acct),
                Some(aifina_authz::BankAccountLatchState::Verified { .. })
            ))
        })
        .map_err(|e| e.to_string())?;
    assert!(
        is_verified,
        "M3: idempotent replay of bank account upsert must NOT re-arm cleared latch"
    );

    // Creator can still approve a subsequent payment on the verified bank account!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_owner),
        state.command_bus.dispatch(
            &ctx_owner,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-r3-m3-owner-after-replay".to_owned(),
                payload: json!({
                    "resourceId": "pay_r3_m3_2",
                    "bankAccount": acct,
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    payroll::assert_sticky_suppression(&state, addr, &org_a).await?;

    shutdown.cancel();
    Ok(())
}
