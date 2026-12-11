use super::*;

pub(super) async fn assert_executive_access(
    su: &PgPool,
    actor_owner: &ActorId,
    org_s: &str,
    addr: SocketAddr,
) -> Result<(), String> {
    // 4. B5 + B6 + M6 on live PG19: Switch owner back to `owner` (general read_sensitive = true).
    //    WITHOUT `?sensitivity` filter:
    //    - Executive-secret entry `jrn_...903` is WITHHELD until `authz_resource_grant` is present!
    //    - `visibleLines` uses L0 Money wire `{currency, minor}` strings!
    //    - WORM `authz_read_audit` row is STILL inserted server-side (`pii_subject`, then `executive_payroll`)!
    let (st_back, raw_back, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/personas/activate",
        &[
            ("Authorization", "Bearer tok_pg_owner"),
            ("Idempotency-Key", "idem-p24-pg-switch-owner-back-01"),
        ],
        Some(json!({ "targetPersona": "owner" })),
    )
    .await?;
    assert_eq!(
        st_back,
        StatusCode::OK,
        "activate owner back failed: {raw_back}"
    );

    let (st_no_grant, _, v_no_grant) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_no_grant, StatusCode::OK);
    assert_eq!(
        v_no_grant["data"]["visibleLines"].as_array().map(Vec::len),
        Some(4),
        "B5: executive-secret entry must be withheld without authz_resource_grant: {v_no_grant}"
    );
    assert_eq!(v_no_grant["data"]["maskedSensitiveRows"], json!(true));
    assert_eq!(v_no_grant["data"]["totalDebitMinor"], json!("620000"));
    assert_eq!(
        v_no_grant["data"]["visibleLines"][0]["debit"]["currency"],
        json!("RUB")
    );
    assert!(
        v_no_grant["data"]["visibleLines"][0]["debit"]["minor"].is_string(),
        "M6: visibleLines debit.minor must be a decimal string"
    );
    let owner_aud_1: String = sqlx::query(
        "SELECT sensitivity FROM public.authz_read_audit
         WHERE org_id = $1 AND user_id = $2
         ORDER BY occurred_at DESC, id DESC LIMIT 1",
    )
    .bind(org_s)
    .bind(actor_owner.as_str())
    .fetch_one(su)
    .await
    .map_err(|e| e.to_string())?
    .try_get(0)
    .map_err(|e| e.to_string())?;
    assert_eq!(
        owner_aud_1, "pii_subject",
        "B6: omitting sensitivity filter must still audit sensitive rows in PG19"
    );

    // Grant matching `authz_resource_grant` in PG19 -> executive-secret entry now visible & audited as `executive_payroll`!
    sqlx::query(
        "INSERT INTO public.authz_resource_grant
         (id, org_id, created_at, version, subject_user_id, edge_kind, resource_type, resource_id, ability_id, granted_by, valid_to)
         VALUES
         ('arg_01J00000000000000000000999', $1, 1000, 1, $2, 'allow', 'payroll_register', 'pay_01J00000000000000000000999', 'abi_01J00000000000000000000066', $2, NULL)
         ON CONFLICT DO NOTHING",
    )
    .bind(org_s)
    .bind(actor_owner.as_str())
    .execute(su)
    .await
    .map_err(|e| e.to_string())?;

    let (st_with_grant, _, v_with_grant) = http_call(
        addr,
        Method::GET,
        "/api/v1/reports/fls-ledger",
        &[("Authorization", "Bearer tok_pg_owner")],
        None,
    )
    .await?;
    assert_eq!(st_with_grant, StatusCode::OK);
    assert_eq!(
        v_with_grant["data"]["visibleLines"]
            .as_array()
            .map(Vec::len),
        Some(6),
        "B5: matching PG authz_resource_grant must reveal executive-secret entry: {v_with_grant}"
    );
    assert_eq!(v_with_grant["data"]["maskedSensitiveRows"], json!(false));
    assert_eq!(v_with_grant["data"]["totalDebitMinor"], json!("1520000"));
    let owner_aud_2: String = sqlx::query(
        "SELECT sensitivity FROM public.authz_read_audit
         WHERE org_id = $1 AND user_id = $2
         ORDER BY occurred_at DESC, id DESC LIMIT 1",
    )
    .bind(org_s)
    .bind(actor_owner.as_str())
    .fetch_one(su)
    .await
    .map_err(|e| e.to_string())?
    .try_get(0)
    .map_err(|e| e.to_string())?;
    assert_eq!(
        owner_aud_2, "executive_payroll",
        "B6: reading executive-secret rows without filter must audit as executive_payroll"
    );
    Ok(())
}
