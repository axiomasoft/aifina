use super::*;

pub(super) struct AssertStaffEpochContext<'a> {
    pub(super) su: &'a PgPool,
    pub(super) cp_pool: &'a PgPool,
    pub(super) state: &'a ApiState,
    pub(super) live_grant_id: &'a str,
    pub(super) live_firm_id: &'a str,
    pub(super) actor_owner: &'a ActorId,
    pub(super) org_alpha: &'a OrgId,
    pub(super) ten_id: &'a TenantId,
    pub(super) addr: SocketAddr,
}

pub(super) async fn assert_staff_epoch(ctx: AssertStaffEpochContext<'_>) -> Result<(), String> {
    let AssertStaffEpochContext {
        su,
        cp_pool,
        state,
        live_grant_id,
        live_firm_id,
        actor_owner,
        org_alpha,
        ten_id,
        addr,
    } = ctx;
    // 6. Live HTTP rejects stale partner session immediately (< 1s) when staff_epoch is bumped in `aifina_cp`.
    sqlx::query("UPDATE aifina_cp.cp_partner_client_grant SET status = 'ACTIVE' WHERE id = $1")
        .bind(live_grant_id)
        .execute(su)
        .await
        .map_err(|e| e.to_string())?;
    let epochs = TenantPodRepo::get_partner_session_epochs(
        cp_pool,
        live_firm_id,
        actor_owner.as_str(),
        org_alpha.as_str(),
    )
    .await
    .map_err(|e| e.to_string())?
    .ok_or("missing partner binding")?;
    state.register_bearer_session(
        "tok_partner_staff_rev_live",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_alpha.clone(),
            actor_id: actor_owner.clone(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: u64::try_from(epochs.staff_epoch).map_err(|e| e.to_string())?,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
        },
    );
    state.register_partner_session_binding(
        "tok_partner_staff_rev_live",
        PartnerSessionBinding {
            partner_firm_id: live_firm_id.to_owned(),
            assignment_epoch: epochs.assignment_epoch,
            engagement_epoch: epochs.engagement_epoch,
            lane_role: Some(aifina_partners::conveyor::ConveyorRole::LeadAccountant),
        },
    );
    let (st_partner_ok, _, body_partner_ok) = http_call(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_partner_staff_rev_live",
        None,
        None,
        None,
    )
    .await?;
    assert_eq!(st_partner_ok, StatusCode::OK, "{body_partner_ok}");

    let t_bump = Instant::now();
    let next = TenantPodRepo::bump_partner_staff_epoch(cp_pool, live_firm_id, epochs.staff_epoch)
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(next, epochs.staff_epoch + 1);
    let (st_partner_revoked, _, val_partner_revoked) = http_call(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_partner_staff_rev_live",
        None,
        None,
        None,
    )
    .await?;
    assert!(t_bump.elapsed().as_millis() < 1_000);
    assert_eq!(st_partner_revoked, StatusCode::FORBIDDEN);
    assert_eq!(
        val_partner_revoked["code"].as_str(),
        Some("aifina.auth.partner_staff_revoked")
    );
    Ok(())
}
