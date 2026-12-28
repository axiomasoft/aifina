use super::{
    AffinityAllocator, PgPool, PgStoreError, PlacementAllocationRequest, PodCatalogEntry,
    PodStatus, PodTierKind, Row, TenantPlacementRecord,
};

/// Reserves pod capacity and persists `cp_tenant_placement` atomically in a single
/// Control Plane transaction (`aifina_cp`).
///
/// Safe under concurrent allocation and idempotent retries for the same `org_id`.
pub async fn allocate_and_persist_placement(
    cp_pool: &PgPool,
    req: &PlacementAllocationRequest,
) -> Result<TenantPlacementRecord, PgStoreError> {
    let mut tx = cp_pool
        .begin()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    // Serialize concurrent holding/partner allocations deterministically without deadlocks.
    let lock_key = req
        .partner_firm_id
        .as_deref()
        .unwrap_or(&req.tenant_account_id);
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended('alloc:' || $1, 0))")
        .bind(lock_key)
        .execute(&mut *tx)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    // Idempotent retry: if org already placed, return existing placement without bumping capacity.
    if let Some(existing_row) = sqlx::query(
        "SELECT p.org_id, p.tenant_account_id, p.pod_id, p.db_name, p.affinity_bucket,
                p.quota_rank, p.placement_epoch, p.freeze_state,
                c.odyssey_rw_endpoint, c.odyssey_ro_endpoint, c.tier_kind
         FROM aifina_cp.cp_tenant_placement p
         JOIN aifina_cp.cp_pod_catalog c ON c.pod_id = p.pod_id
         WHERE p.org_id = $1",
    )
    .bind(&req.org_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?
    {
        tx.commit()
            .await
            .map_err(|e| PgStoreError::Backend(e.to_string()))?;
        let tier_str: String = existing_row.get("tier_kind");
        return Ok(TenantPlacementRecord {
            org_id: existing_row.get("org_id"),
            tenant_account_id: existing_row.get("tenant_account_id"),
            pod_id: existing_row.get("pod_id"),
            db_name: existing_row.get("db_name"),
            affinity_bucket: existing_row.get("affinity_bucket"),
            quota_rank: existing_row.get("quota_rank"),
            placement_epoch: existing_row.get("placement_epoch"),
            freeze_state: existing_row.get("freeze_state"),
            odyssey_rw_endpoint: existing_row.get("odyssey_rw_endpoint"),
            odyssey_ro_endpoint: existing_row.get("odyssey_ro_endpoint"),
            tier_kind: PodTierKind::from_sql_str(&tier_str)?,
        });
    }

    // Check existing holding pod for this L1 tenant_account_id
    let existing_holding_pod: Option<String> = sqlx::query_scalar(
        "SELECT pod_id FROM aifina_cp.cp_tenant_placement WHERE tenant_account_id = $1 ORDER BY org_id LIMIT 1",
    )
    .bind(&req.tenant_account_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    // Check existing partner SHARED_PODs for this L0 partner_firm_id
    let existing_partner_pods: Vec<String> = if let Some(pfid) = &req.partner_firm_id {
        sqlx::query_scalar(
            "SELECT DISTINCT p.pod_id
             FROM aifina_cp.cp_partner_client_grant g
             JOIN aifina_cp.cp_tenant_placement p ON p.org_id = g.org_id
             JOIN aifina_cp.cp_pod_catalog c ON c.pod_id = p.pod_id
             WHERE g.partner_firm_id = $1
               AND g.status = 'ACTIVE'
               AND c.tier_kind = 'SHARED_POD'
             ORDER BY p.pod_id",
        )
        .bind(pfid)
        .fetch_all(&mut *tx)
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?
    } else {
        Vec::new()
    };

    // Lock pod catalog rows in deterministic order
    let pod_rows = sqlx::query(
        "SELECT pod_id, tier_kind, region_code, odyssey_rw_endpoint, odyssey_ro_endpoint,
                direct_pg_migrator_dsn_ref, capacity_max_orgs, active_orgs_count,
                approx_journal_lines, status
         FROM aifina_cp.cp_pod_catalog
         ORDER BY pod_id
         FOR UPDATE",
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    let mut pods = Vec::with_capacity(pod_rows.len());
    for r in pod_rows {
        let tk: String = r.get("tier_kind");
        let st: String = r.get("status");
        pods.push(PodCatalogEntry {
            pod_id: r.get("pod_id"),
            tier_kind: PodTierKind::from_sql_str(&tk)?,
            region_code: r.get("region_code"),
            odyssey_rw_endpoint: r.get("odyssey_rw_endpoint"),
            odyssey_ro_endpoint: r.get("odyssey_ro_endpoint"),
            direct_pg_migrator_dsn_ref: r.get("direct_pg_migrator_dsn_ref"),
            capacity_max_orgs: r.get("capacity_max_orgs"),
            active_orgs_count: r.get("active_orgs_count"),
            approx_journal_lines: r.get("approx_journal_lines"),
            status: PodStatus::from_sql_str(&st)?,
        });
    }

    let mut effective_req = req.clone();
    // Authoritative Control Plane holding placement always overrides any caller hint.
    effective_req.existing_holding_pod_id = existing_holding_pod;
    // Always start from the authoritative DB partner-pod list so a stale/partial client hint
    // can NEVER narrow the partner's active pods and defeat the 2-pod Partner Affinity cap.
    let mut merged_partner_pods = existing_partner_pods;
    for hint_pod in &req.existing_partner_pod_ids {
        let is_known_shared_pod = pods
            .iter()
            .any(|p| p.pod_id == *hint_pod && p.tier_kind == PodTierKind::SharedPod);
        if is_known_shared_pod && !merged_partner_pods.contains(hint_pod) {
            merged_partner_pods.push(hint_pod.clone());
        }
    }
    effective_req.existing_partner_pod_ids = merged_partner_pods;

    let decision = AffinityAllocator::plan_placement(&effective_req, &pods)?;

    // Reserve capacity in the same transaction (enforcing both SHARED_POD caps AND
    // single-account exclusivity on DEDICATED_DB).
    let updated = sqlx::query(
        "UPDATE aifina_cp.cp_pod_catalog c
         SET active_orgs_count = active_orgs_count + 1,
             updated_at = now()
         WHERE c.pod_id = $1
           AND (
               (c.tier_kind = 'SHARED_POD'
                AND c.status = 'ONLINE_ACCEPTING'
                AND c.active_orgs_count < LEAST(c.capacity_max_orgs, 4000)
                AND c.approx_journal_lines < 150000000)
               OR
               (c.tier_kind = 'DEDICATED_DB'
                AND NOT EXISTS (
                    SELECT 1 FROM aifina_cp.cp_tenant_placement p2
                    WHERE p2.pod_id = c.pod_id
                      AND p2.tenant_account_id <> $2
                ))
           )
         RETURNING odyssey_rw_endpoint, odyssey_ro_endpoint, tier_kind",
    )
    .bind(&decision.pod_id)
    .bind(&req.tenant_account_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    let Some(pod_row) = updated else {
        let _ = tx.rollback().await;
        return Err(PgStoreError::Backend(format!(
            "capacity reservation rejected for pod `{}`",
            decision.pod_id
        )));
    };

    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement
             (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, $3, $4, $5, 100, 1, 'ACTIVE')",
    )
    .bind(&req.org_id)
    .bind(&req.tenant_account_id)
    .bind(&decision.pod_id)
    .bind(&decision.db_name)
    .bind(decision.affinity_bucket)
    .execute(&mut *tx)
    .await
    .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    tx.commit()
        .await
        .map_err(|e| PgStoreError::Backend(e.to_string()))?;

    let tier_str: String = pod_row.get("tier_kind");
    Ok(TenantPlacementRecord {
        org_id: req.org_id.clone(),
        tenant_account_id: req.tenant_account_id.clone(),
        pod_id: decision.pod_id,
        db_name: decision.db_name,
        affinity_bucket: decision.affinity_bucket,
        quota_rank: 100,
        placement_epoch: 1,
        freeze_state: "ACTIVE".to_owned(),
        odyssey_rw_endpoint: pod_row.get("odyssey_rw_endpoint"),
        odyssey_ro_endpoint: pod_row.get("odyssey_ro_endpoint"),
        tier_kind: PodTierKind::from_sql_str(&tier_str)?,
    })
}
