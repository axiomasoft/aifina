use super::*;

pub(super) async fn abort_failed_writes(
    fail_next_bus: &AtomicBool,
    state: &ApiState,
    addr: SocketAddr,
    org_a: &OrgId,
    usr_owner: &ActorId,
    ses_owner: &SessionId,
    now: i64,
) -> Result<(), String> {
    // --- M2: Failed Break-Glass mutation leaves ZERO committed sod_audit_log rows ---
    fail_next_bus.store(true, Ordering::SeqCst);
    let audit_before = state
        .authz
        .with_lock(|st| Ok(st.sod_audit_log.len()))
        .map_err(|e| e.to_string())?;
    let (st_m2, _, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-m2-fail-bg-01"),
            ("X-Human-Actor-Proof", "mfa_own_sign"),
        ],
        Some(json!({
            "resourceId": "pay_m2_fail",
            "breakGlassReason": "Emergency statutory tax deadline payment",
            "targets": [{ "documentId": "doc_m2", "inn": "7707083893" }]
        })),
    )
    .await?;
    assert_eq!(st_m2, StatusCode::BAD_GATEWAY);
    let audit_after = state
        .authz
        .with_lock(|st| Ok(st.sod_audit_log.len()))
        .map_err(|e| e.to_string())?;
    assert_eq!(
        audit_after, audit_before,
        "failed mutation must not leave committed SoD audit"
    );

    // --- M1: Failed control-plane PG write leaves role grant UNPUBLISHED ---
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: usr_owner.clone(),
        session_id: ses_owner.clone(),
        proof_token: "mfa_own_grant".to_owned(),
        issued_at_epoch_seconds: now - 5,
        max_age_seconds: 300,
    });
    let rv_before = state
        .authz
        .with_lock(|st| Ok(st.registry.rules_version(org_a)))
        .map_err(|e| e.to_string())?;
    state.authz.set_control_plane_pg_failure(true);
    let (st_m1, _, _) = send_http(
        addr,
        Method::POST,
        "/api/v1/authz/roles/grant",
        &[
            ("Authorization", "Bearer tok_own"),
            ("Idempotency-Key", "idem-r2-m1-pg-fail-01"),
            ("X-Human-Actor-Proof", "mfa_own_grant"),
        ],
        Some(json!({
            "userId": "usr_01J00000000000000000000099",
            "roleId": "builtin.warehouse_manager"
        })),
    )
    .await?;
    state.authz.set_control_plane_pg_failure(false);
    assert_eq!(st_m1, StatusCode::BAD_GATEWAY);
    let (rv_after, allowed_after) = state
        .authz
        .with_lock(|st| {
            Ok((
                st.registry.rules_version(org_a),
                st.registry
                    .allowed_personas(org_a, "usr_01J00000000000000000000099", now),
            ))
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(rv_after, rv_before);
    assert!(
        allowed_after.is_empty(),
        "failed PG write must leave role grant unpublished in memory"
    );
    Ok(())
}
