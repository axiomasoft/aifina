use super::*;

pub(super) async fn assert_grant_expiry(
    state: &ApiState,
    addr: SocketAddr,
    su: &PgPool,
    org_s: &str,
    actor_owner: &ActorId,
    t_past: i64,
    pg_now_secs: i64,
) -> Result<(), String> {
    // --- B5 (1): Wrong ability, wrong resource_type, wrong edge_kind, and grant expired vs live PG NOW()
    // even when `valid_to > snapshot.compiled_at_secs * 1000` MUST ALL withhold executive row! ---
    let expired_after_snapshot_ms = (t_past + 1_800) * 1000;
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000921', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000065', $2, NULL),
         ('arg_01J00000000000000000000922', $1, 1000, 1, $2, 'allow', 'doc_document',     'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, NULL),
         ('arg_01J00000000000000000000923', $1, 1000, 1, $2, 'deny',  'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, NULL),
         ('arg_01J00000000000000000000924', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, $3)",
    )
    .bind(org_s)
    .bind(actor_owner.as_str())
    .bind(expired_after_snapshot_ms)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_b5_deny, _, v_b5_deny) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_b5_deny, StatusCode::OK);
    assert_eq!(
        v_b5_deny["data"]["visibleLines"].as_array().map(Vec::len),
        Some(2),
        "B5: mismatched ability/resource_type/edge_kind or expired vs NOW() must withhold executive row: {v_b5_deny}"
    );
    assert_eq!(v_b5_deny["data"]["maskedSensitiveRows"], json!(true));

    // --- B5 (2): Matching live grant reveals executive row, then expires while snapshot stays WARM! ---
    state.set_clock_override_epoch_secs(Some(pg_now_secs));
    let valid_60s_ms = (pg_now_secs + 60) * 1000;
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000925', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, $3)",
    )
    .bind(org_s)
    .bind(actor_owner.as_str())
    .bind(valid_60s_ms)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_b5_ok, _, v_b5_ok) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_b5_ok, StatusCode::OK);
    assert_eq!(
        v_b5_ok["data"]["visibleLines"].as_array().map(Vec::len),
        Some(4),
        "B5: exact matching live grant must reveal executive row: {v_b5_ok}"
    );
    assert_eq!(v_b5_ok["data"]["maskedSensitiveRows"], json!(false));

    // Advance live clock past valid_to WITHOUT bumping rules_version (snapshot stays WARM!) -> MUST withhold!
    state.set_clock_override_epoch_secs(Some(pg_now_secs + 120));
    let (st_b5_warm_exp, _, v_b5_warm_exp) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_b5_warm_exp, StatusCode::OK);
    assert_eq!(
        v_b5_warm_exp["data"]["visibleLines"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "B5: grant expiring while snapshot is warm must NOT qualify: {v_b5_warm_exp}"
    );
    assert_eq!(v_b5_warm_exp["data"]["maskedSensitiveRows"], json!(true));

    // Exact `executive_resource_type` check: entry requires `pay_gl_subledger_link`, so a live
    // `payroll_register` grant must NOT qualify until a matching `pay_gl_subledger_link` grant exists.
    state.set_clock_override_epoch_secs(Some(pg_now_secs));
    sqlx::query(
        "UPDATE public.fin_journal_line_classification
         SET executive_resource_type = 'pay_gl_subledger_link'
         WHERE org_id = $1 AND entry_id = 'jrn_01J00000000000000000000912'",
    )
    .bind(org_s)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;
    let (st_rt_mismatch, _, v_rt_mismatch) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_rt_mismatch, StatusCode::OK);
    assert_eq!(
        v_rt_mismatch["data"]["visibleLines"]
            .as_array()
            .map(Vec::len),
        Some(2),
        "B5: grant with mismatched resource_type must withhold executive row: {v_rt_mismatch}"
    );
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000926', $1, 1000, 1, $2, 'allow', 'pay_gl_subledger_link', 'pay_01J00000000000000000000912', 'abi_01J00000000000000000000066', $2, $3)",
    )
    .bind(org_s)
    .bind(actor_owner.as_str())
    .bind(valid_60s_ms)
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;
    let (st_rt_match, _, v_rt_match) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_r3_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_rt_match, StatusCode::OK);
    assert_eq!(
        v_rt_match["data"]["visibleLines"].as_array().map(Vec::len),
        Some(4),
        "B5: exact matching resource_type + ability + live valid_to must reveal executive row: {v_rt_match}"
    );
    Ok(())
}
