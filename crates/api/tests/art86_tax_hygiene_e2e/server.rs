use super::*;

pub(super) async fn seed_art86_fixtures(
    su: &PgPool,
    ten_id: &str,
    org_alpha: &str,
    org_beta: &str,
    actor_owner: &str,
    live_firm_id: &str,
    live_grant_id: &str,
) -> Result<(), String> {
    sqlx::query(
        "INSERT INTO public.ref_currency \
         (id, code, numeric_code, minor_exponent, rounding_mode_amount, rounding_mode_price, created_at) \
         VALUES ('cur_01J00000000000000000000001', 'RUB', '643', 2, 'HALF_UP', 'HALF_UP', 1000) \
         ON CONFLICT (code) DO NOTHING",
    )
    .execute(su)
    .await
    .map_err(|e| format!("seed ref_currency: {e}"))?;

    sqlx::query(
        "INSERT INTO public.core_organization \
         (id, created_at, name, country_jurisdiction_id, functional_currency, org_kind, tenant_account_id, placement_epoch, write_fence_state, settings) \
         VALUES \
         ($1, 1000, 'Org Alpha', 'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}'), \
         ($2, 1000, 'Org Beta',  'RU', 'RUB', 'LEGAL_ENTITY', $3, 1, 'ACTIVE', '{}') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(org_alpha)
    .bind(org_beta)
    .bind(ten_id)
    .execute(su)
    .await
    .map_err(|e| format!("seed core_organization: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan) \
         VALUES ($1, $2, 'Tenant Alpha', 'PRO') ON CONFLICT (id) DO NOTHING",
    )
    .bind(ten_id)
    .bind(actor_owner)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_tenant_account: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog \
         (pod_id, tier_kind, region_code, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status) \
         VALUES ('pod_art86', 'SHARED_POD', 'ru-msk', 'postgres://odyssey/rw', 'postgres://odyssey/ro', 'vault://mig', 4000, 'ONLINE_ACCEPTING') \
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_pod_catalog: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, placement_epoch, freeze_state) \
         VALUES ($1, $2, 'pod_art86', 'aifina_api_p22', 1, 'ACTIVE'), \
                ($3, $2, 'pod_art86', 'aifina_api_p22', 1, 'ACTIVE') ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(org_alpha)
    .bind(ten_id)
    .bind(org_beta)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_tenant_placement: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_firm (id, owner_identity_id, slug, brand_name, affinity_bucket, staff_epoch, status) \
         VALUES ($1, $2, 'partner-art86', 'Partner Art86', 1, 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_firm_id)
    .bind(actor_owner)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_firm: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_staff (id, partner_firm_id, identity_id, conveyor_role, assignment_epoch, status) \
         VALUES ('stf_01J00000000000000000001101', $1, $2, 'LEAD_ACCOUNTANT', 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_firm_id)
    .bind(actor_owner)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_staff: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_grant \
         (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, mchd_registry_guid, engagement_epoch, staff_epoch_snapshot, status) \
         VALUES ($1, $2, $3, $4, 'COLLABORATIVE', 'direct', '550e8400-e29b-41d4-a716-446655440000', 1, 1, 'ACTIVE') \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_grant_id)
    .bind(live_firm_id)
    .bind(ten_id)
    .bind(org_alpha)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_client_grant: {e}"))?;

    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_pool_assignment \
         (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role, assignment_epoch, engagement_epoch, is_active) \
         VALUES ('pas_01J00000000000000000001101', $1, 'stf_01J00000000000000000001101', 'art86', $2, 'LEAD_ACCOUNTANT', 1, 1, TRUE) \
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(live_firm_id)
    .bind(org_alpha)
    .execute(su)
    .await
    .map_err(|e| format!("seed cp_partner_pool_assignment: {e}"))?;

    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn http_call_with_headers(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    idemp_key: Option<&str>,
    human_proof: Option<&str>,
    extra_headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, HeaderMap, String, Value), String> {
    let stream = TcpStream::connect(addr).await.map_err(|e| e.to_string())?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .map_err(|e| e.to_string())?;
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let raw_bytes = body
        .map(|v| serde_json::to_vec(&v).unwrap_or_default())
        .unwrap_or_default();
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header("Host", addr.to_string())
        .header("Authorization", format!("Bearer {bearer}"))
        .header("Content-Type", "application/json");
    if let Some(ik) = idemp_key {
        builder = builder.header("Idempotency-Key", ik);
    }
    if let Some(hp) = human_proof {
        builder = builder.header("X-Human-Actor-Proof", hp);
    }
    for (k, v) in extra_headers {
        builder = builder.header(*k, *v);
    }
    let req = builder
        .body(Full::new(Bytes::from(raw_bytes)))
        .map_err(|e| e.to_string())?;
    let resp = sender.send_request(req).await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let resp_headers = resp.headers().clone();
    let bytes = resp
        .into_body()
        .collect()
        .await
        .map_err(|e| e.to_string())?
        .to_bytes();
    let text = String::from_utf8(bytes.to_vec()).map_err(|e| e.to_string())?;
    let parsed = serde_json::from_str::<Value>(&text).unwrap_or_else(|_| json!({}));
    Ok((status, resp_headers, text, parsed))
}

pub(super) async fn http_call(
    addr: SocketAddr,
    method: Method,
    path: &str,
    bearer: &str,
    idemp_key: Option<&str>,
    human_proof: Option<&str>,
    body: Option<Value>,
) -> Result<(StatusCode, String, Value), String> {
    let (st, _hdrs, text, val) = http_call_with_headers(
        addr,
        method,
        path,
        bearer,
        idemp_key,
        human_proof,
        &[],
        body,
    )
    .await?;
    Ok((st, text, val))
}
