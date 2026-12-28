use super::*;

pub(super) async fn assert_mandate_revocation(
    su: &PgPool,
    addr: SocketAddr,
    live_grant_id: &str,
    live_firm_id: &str,
) -> Result<(), String> {
    // 3. Live Control Plane `aifina_cp.cp_partner_client_grant` L0 MChD 003 enforcement + live revocation.
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_client_grant \
         SET status = 'ACTIVE', mchd_registry_guid = NULL WHERE id = $1",
    )
    .bind(live_grant_id)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_no_mchd, raw_no_mchd, val_no_mchd) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_owner_solo",
        Some("art86_l0_no_mchd_0123456789abcde"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "partner_l0_gateway",
            "partnerFirmId": live_firm_id
        })),
    )
    .await?;
    assert_eq!(st_no_mchd, StatusCode::FORBIDDEN);
    assert_eq!(
        val_no_mchd["code"].as_str(),
        Some("aifina.auth.mchd_required")
    );
    let recanon_mchd = canonicalize_jcs_string(&val_no_mchd).map_err(|e| e.to_string())?;
    assert_eq!(raw_no_mchd, recanon_mchd);

    // Populate active MChD 003 in Control Plane DB -> fresh server IMMEDIATELY authorizes (201 Created).
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_client_grant \
         SET status = 'ACTIVE', mchd_registry_guid = '550e8400-e29b-41d4-a716-446655440000' \
         WHERE id = $1",
    )
    .bind(live_grant_id)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_mchd_ok, _, val_mchd_ok) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_chief_solo",
        Some("art86_l0_with_mchd_0123456789abc"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "partner_l0_gateway",
            "partnerFirmId": live_firm_id
        })),
    )
    .await?;
    assert_eq!(
        st_mchd_ok,
        StatusCode::CREATED,
        "fresh server must authorize active DB cp_partner_client_grant: {val_mchd_ok}"
    );

    // Revoke grant in Control Plane DB -> IMMEDIATELY denied with 403 `aifina.auth.mchd_required`.
    sqlx::query(
        "UPDATE aifina_cp.cp_partner_client_grant \
         SET status = 'TERMINATED_BY_CLIENT_HANDOVER' WHERE id = $1",
    )
    .bind(live_grant_id)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_revoked, _, val_revoked) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_owner_solo",
        Some("art86_l0_revoked_0123456789abcde"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "partner_l0_gateway",
            "partnerFirmId": live_firm_id
        })),
    )
    .await?;
    assert_eq!(st_revoked, StatusCode::FORBIDDEN);
    assert_eq!(
        val_revoked["code"].as_str(),
        Some("aifina.auth.mchd_required")
    );
    Ok(())
}
