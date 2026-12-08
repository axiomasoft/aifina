use super::*;

pub(super) async fn verify_restricted_sessions(
    addr: SocketAddr,
    org_alpha: &OrgId,
    su: &PgPool,
) -> Result<(), String> {
    // Regression (Major 10): Production router MUST NOT expose `/api/v1/tenancy/rls-probe`!
    let (st_probe_get, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/tenancy/rls-probe",
        "tok_alpha_dir1_plain",
        None,
        None,
    )
    .await?;
    assert_eq!(
        st_probe_get,
        StatusCode::NOT_FOUND,
        "production router must not mount GET /api/v1/tenancy/rls-probe"
    );

    // Regression (Blocker 2): Authenticated `builtin.auditor` can read via HTTP (200 OK)
    // but CANNOT write via HTTP (rejected by FORCE RLS 42501 -> 403 Forbidden)!
    let (st_aud_read, _) = send_http(
        addr,
        Method::GET,
        "/api/v1/org/current",
        "tok_alpha_auditor",
        None,
        None,
    )
    .await?;
    assert_eq!(st_aud_read, StatusCode::OK);
    let aud_write_key = "p22_auditor_write_blocked_0001234";
    let (st_aud_write, val_aud_write) = send_http(
        addr,
        Method::POST,
        "/api/v1/org/switch",
        "tok_alpha_auditor",
        Some(aud_write_key),
        Some(json!({ "orgId": org_alpha.as_str() })),
    )
    .await?;
    assert_eq!(
        st_aud_write,
        StatusCode::FORBIDDEN,
        "builtin.auditor HTTP write must be rejected with 403: {val_aud_write}"
    );
    assert_eq!(
        val_aud_write["code"].as_str(),
        Some("aifina.security.rls_violation")
    );

    // Regression (Major 2): Verified sandbox session MUST NOT claim a production `cmd_receipt`!
    let sb_write_key = "p22_sandbox_receipt_denied_000123";
    let (st_sb_write, val_sb_write) = send_http(
        addr,
        Method::POST,
        "/api/v1/org/switch",
        "tok_alpha_sandbox",
        Some(sb_write_key),
        Some(json!({ "orgId": org_alpha.as_str() })),
    )
    .await?;
    assert_eq!(
        st_sb_write,
        StatusCode::FORBIDDEN,
        "sandbox HTTP write must be rejected at TX1 receipt claim: {val_sb_write}"
    );
    let sb_receipt_cnt: i64 =
        sqlx::query_scalar("SELECT count(*) FROM public.cmd_receipt WHERE idempotency_key = $1")
            .bind(sb_write_key)
            .fetch_one(su)
            .await
            .map_err(|e| e.to_string())?;
    assert_eq!(
        sb_receipt_cnt, 0,
        "sandbox request must leave 0 production cmd_receipt rows"
    );
    Ok(())
}
