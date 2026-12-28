use super::*;

pub(super) async fn assert_unassigned_denied(
    state: &ApiState,
    addr: SocketAddr,
    ten_a: &TenantId,
    org_a: &OrgId,
) -> Result<(), String> {
    // --- B1: Unassigned session MUST fail closed at middleware AND direct CommandBus ---
    let usr_unassigned =
        ActorId::parse("usr_01J00000000000000000000090").map_err(|e| e.to_string())?;
    let ses_unassigned =
        SessionId::parse("ses_01J00000000000000000000090").map_err(|e| e.to_string())?;
    crate::jwt_harness::on(state).reg(
        "tok_unassigned",
        BearerSession {
            tenant_id: ten_a.clone(),
            org_id: org_a.clone(),
            actor_id: usr_unassigned.clone(),
            actor_kind: ActorKind::Human,
            session_id: ses_unassigned.clone(),
            active_role_id: "owner".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );
    let (st_b1, v_b1, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_unassigned")],
        None,
    )
    .await?;
    assert_eq!(st_b1, StatusCode::FORBIDDEN);
    assert_eq!(v_b1["code"], json!("aifina.auth.permission_denied"));

    let direct_ctx = TenantCtx {
        tenant_id: ten_a.clone(),
        org_id: org_a.clone(),
        actor_id: usr_unassigned,
        actor_kind: ActorKind::Human,
        session_id: ses_unassigned,
        active_role_id: "owner".to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".to_owned(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    };
    let direct_res = state
        .command_bus
        .dispatch(
            &direct_ctx,
            CommandEnvelope {
                command_key: "ledger.post_manual_memo".to_owned(),
                idempotency_key: "idem-b1-direct".to_owned(),
                payload: json!({ "bookCode": "RSBU" }),
            },
        )
        .await;
    assert!(
        direct_res.is_err(),
        "unassigned direct dispatch must fail closed"
    );
    Ok(())
}
