use super::{ConveyorRole, PartnerError, PgPool, Postgres, Row, Transaction};

/// Acquires a short Control Plane `FOR SHARE` row lock on ALL FOUR partner rows
/// (`cp_partner_firm`, `cp_partner_staff`, `cp_partner_client_grant`, `cp_partner_pool_assignment`)
/// and verifies all rows are `ACTIVE`, lane matches (when specified), and all three epochs match.
/// Caller holds the returned transaction across pod TX2 commit to linearize with concurrent
/// `revoke_staff_instant` and `Client Handover`.
#[allow(clippy::too_many_arguments)]
pub async fn acquire_cp_partner_shared_lock(
    cp_pool: &PgPool,
    partner_firm_id: &str,
    staff_identity_id: &str,
    org_id: &str,
    expected_staff_epoch: i64,
    expected_assignment_epoch: i64,
    expected_engagement_epoch: i64,
    expected_lane: Option<ConveyorRole>,
) -> Result<Transaction<'static, Postgres>, PartnerError> {
    let mut tx = cp_pool
        .begin()
        .await
        .map_err(|e| PartnerError::Backend(format!("cp shared lock begin failed: {e}")))?;

    let row = sqlx::query(
        "SELECT f.staff_epoch, f.status AS firm_status,
                s.assignment_epoch, s.status AS staff_status,
                g.engagement_epoch, g.status AS grant_status,
                pa.is_active AS pool_active, pa.conveyor_role AS pool_lane_role,
                pa.assignment_epoch AS pool_assign_epoch,
                pa.engagement_epoch AS pool_eng_epoch
         FROM aifina_cp.cp_partner_firm f
         JOIN aifina_cp.cp_partner_staff s
           ON s.partner_firm_id = f.id AND s.identity_id = $2
         JOIN aifina_cp.cp_partner_client_grant g
           ON g.partner_firm_id = f.id AND g.org_id = $3 AND g.status = 'ACTIVE'
         JOIN aifina_cp.cp_partner_pool_assignment pa
           ON pa.partner_firm_id = f.id AND pa.staff_id = s.id
          AND pa.client_org_id = $3 AND pa.is_active = TRUE
         WHERE f.id = $1
         FOR SHARE OF f, s, g, pa",
    )
    .bind(partner_firm_id)
    .bind(staff_identity_id)
    .bind(org_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| PartnerError::Backend(format!("cp shared lock query failed: {e}")))?;

    let Some(r) = row else {
        let _ = tx.rollback().await;
        return Err(PartnerError::Revoked(format!(
            "no active partner binding/pool assignment for ({partner_firm_id}, {staff_identity_id}, {org_id})"
        )));
    };

    let firm_status: String = r.get("firm_status");
    let staff_status: String = r.get("staff_status");
    let grant_status: String = r.get("grant_status");
    let staff_epoch: i64 = r.get("staff_epoch");
    let assignment_epoch: i64 = r.get("assignment_epoch");
    let engagement_epoch: i64 = r.get("engagement_epoch");
    let pool_active: bool = r.get("pool_active");
    let pool_assign_epoch: i64 = r.get("pool_assign_epoch");
    let pool_eng_epoch: i64 = r.get("pool_eng_epoch");
    let lane_raw: String = r.get("pool_lane_role");
    let active_lane = ConveyorRole::parse(&lane_raw)?;

    if firm_status != "ACTIVE"
        || staff_status != "ACTIVE"
        || grant_status != "ACTIVE"
        || !pool_active
    {
        let _ = tx.rollback().await;
        return Err(PartnerError::Revoked(
            "partner binding or pool assignment is not ACTIVE".to_owned(),
        ));
    }
    if let Some(lane) = expected_lane
        && active_lane != lane
    {
        let _ = tx.rollback().await;
        return Err(PartnerError::LanePermissionDenied(format!(
            "active pool lane `{}` != expected `{}`",
            active_lane.as_str(),
            lane.as_str()
        )));
    }
    if staff_epoch != expected_staff_epoch
        || assignment_epoch != expected_assignment_epoch
        || engagement_epoch != expected_engagement_epoch
        || pool_assign_epoch != expected_assignment_epoch
        || pool_eng_epoch != expected_engagement_epoch
    {
        let _ = tx.rollback().await;
        return Err(PartnerError::Revoked(format!(
            "partner epochs ({expected_staff_epoch}, {expected_assignment_epoch}, {expected_engagement_epoch}) != live ({staff_epoch}, {assignment_epoch}, {engagement_epoch})"
        )));
    }
    Ok(tx)
}
