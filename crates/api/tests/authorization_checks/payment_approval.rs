use super::*;

pub(super) struct VerifyBankAccountContext<'a> {
    pub(super) fail_next_bus: &'a AtomicBool,
    pub(super) state: &'a ApiState,
    pub(super) org_a: &'a OrgId,
    pub(super) ten_a: &'a TenantId,
    pub(super) usr_owner: &'a ActorId,
    pub(super) ses_owner: &'a SessionId,
    pub(super) usr_cfo: &'a ActorId,
    pub(super) ses_cfo: &'a SessionId,
    pub(super) now: i64,
}

pub(super) async fn verify_bank_account(ctx: VerifyBankAccountContext<'_>) -> Result<(), String> {
    let VerifyBankAccountContext {
        fail_next_bus,
        state,
        org_a,
        ten_a,
        usr_owner,
        ses_owner,
        usr_cfo,
        ses_cfo,
        now,
    } = ctx;
    // --- M3: SOD-01 latch lifecycle in live CommandBus execution ---
    // Grant `builtin.chief_accountant` to usr_owner (under SoloFasttrack, then restore ControlledMatrix)
    // so usr_owner can upsert a counterparty bank account under `chief_accountant` persona and then
    // attempt self-approval under `owner` persona!
    grant(
        state,
        org_a,
        usr_owner,
        "builtin.chief_accountant",
        None,
        SodGovernanceMode::SoloFasttrack,
        now,
    )?;
    let ctx_owner_chief = TenantCtx {
        tenant_id: ten_a.clone(),
        org_id: org_a.clone(),
        actor_id: usr_owner.clone(),
        actor_kind: ActorKind::Human,
        session_id: ses_owner.clone(),
        active_role_id: "chief_accountant".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let ctx_owner = TenantCtx {
        active_role_id: "owner".to_owned(),
        ..ctx_owner_chief.clone()
    };
    let ctx_cfo = TenantCtx {
        actor_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        active_role_id: "cfo".to_owned(),
        ..ctx_owner.clone()
    };
    let proof_own_m3 = HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_own_m3".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_own_m3.clone());
    let proof_cfo_m3 = HumanActorProof {
        actor_user_id: usr_cfo.clone(),
        session_id: ses_cfo.clone(),
        proof_token: "mfa_cfo_m3".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    };
    state.register_human_actor_proof(proof_cfo_m3.clone());

    // Failed bank account upsert does NOT latch!
    fail_next_bus.store(true, Ordering::SeqCst);
    assert!(
        aifina_api::authz_cqrs::with_human_proof_ctx(
            Some(proof_own_m3.clone()),
            state.command_bus.dispatch(
                &ctx_owner_chief,
                CommandEnvelope {
                    command_key: "party.bank_account.upsert".to_owned(),
                    idempotency_key: "idem-m3-upsert-fail".to_owned(),
                    payload: json!({ "bankAccount": "40702810900000007777" }),
                },
            ),
        )
        .await
        .is_err()
    );
    assert!(
        state
            .authz
            .with_lock(|st| Ok(st
                .sod
                .bank_account_latch(org_a, "40702810900000007777")
                .is_none()))
            .map_err(|e| e.to_string())?
    );
    // Successful upsert latches -> owner self-approval blocked -> CFO payment clears latch -> owner payment succeeds!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own_m3.clone()),
        state.command_bus.dispatch(
            &ctx_owner_chief,
            CommandEnvelope {
                command_key: "party.bank_account.upsert".to_owned(),
                idempotency_key: "idem-m3-upsert-ok".to_owned(),
                payload: json!({ "bankAccount": "40702810900000007777" }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;

    let err_self_pay = aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own_m3.clone()),
        state.command_bus.dispatch(
            &ctx_owner,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-m3-self-pay".to_owned(),
                payload: json!({
                    "resourceId": "pay_m3_1",
                    "bankAccount": "40702810900000007777",
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .err()
    .ok_or("expected SOD-01 self-approval block")?;
    assert_eq!(err_self_pay.code, "aifina.auth.sod_conflict");

    // Distinct principal CFO approves first payment -> clears latch!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_cfo_m3),
        state.command_bus.dispatch(
            &ctx_cfo,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-m3-cfo-pay".to_owned(),
                payload: json!({
                    "resourceId": "pay_m3_2",
                    "bankAccount": "40702810900000007777",
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;
    // Now owner can approve subsequent payment on the verified bank account!
    aifina_api::authz_cqrs::with_human_proof_ctx(
        Some(proof_own_m3),
        state.command_bus.dispatch(
            &ctx_owner,
            CommandEnvelope {
                command_key: "treasury.payment_request.approve".to_owned(),
                idempotency_key: "idem-m3-own-after-verify".to_owned(),
                payload: json!({
                    "resourceId": "pay_m3_3",
                    "bankAccount": "40702810900000007777",
                    "amount": { "minor": "10000", "currency": "RUB" }
                }),
            },
        ),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}
