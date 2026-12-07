//! §4.1 & §4.6 Real-PG 500-Org Zero-Fan-Out Radar (`p95 < 80 ms`, `0` SQL on `pod_01` & `pod_02`),
//! 2nd-Firm Isolation, Radar Signal Idempotency, and Cross-Replica `< 1s` Staff Revocation.

use std::time::Instant;

use aifina_partners::radar_projector::{
    OrgRadarSignalV1, PartnerRadarRepository, PrecloseLight, RadarUpsertOutcome,
};
use aifina_store_pg::PgPartnerRadarRepository;
use hyper::{Method, StatusCode};
use serde_json::json;

use super::{
    PgPartnerCluster, compute_p95_us, fmt_us_as_ms, http_get_keepalive_series_us, http_req,
    issue_assertion_header, make_ulid, register_actor_session,
};

#[tokio::test]
async fn p27_real_pg_500orgs_radar_p95_zero_pod_sql_and_subsecond_revoke() -> Result<(), String> {
    let cluster = PgPartnerCluster::start("radar500").await?;
    let (rep_a, addr_a, cancel_a) = cluster.boot_production_replica().await?;
    let (rep_b, addr_b, cancel_b) = cluster.boot_production_replica().await?;

    let firm_1 = make_ulid("prt", 1);
    let firm_2 = make_ulid("prt", 2);
    let firm1_owner = make_ulid("usr", 1);
    let firm2_owner = make_ulid("usr", 2);
    let staff_id = make_ulid("pst", 10);
    let staff_ident = make_ulid("usr", 10);
    let delegate_ident = make_ulid("usr", 11);
    let tenant_1 = make_ulid("ten", 1);
    let tenant_2 = make_ulid("ten", 2);

    // Seed two partner firms (Firm 1 + Firm 2) to verify strict cross-firm isolation.
    cluster
        .seed_partner_firm(&firm_1, &firm1_owner, "firm-one", "Firm One")
        .await?;
    cluster
        .seed_partner_firm(&firm_2, &firm2_owner, "firm-two", "Firm Two")
        .await?;
    cluster
        .seed_partner_staff(&staff_id, &firm_1, &staff_ident, "PRIMARY_DOCS_OPERATOR")
        .await?;

    // Seed 500 client orgs for Firm 1 split evenly across pod_01 (1..=250) and pod_02 (251..=500).
    let sample_pod1_orgs = [
        make_ulid("org", 1),
        make_ulid("org", 2),
        make_ulid("org", 3),
    ];
    let sample_pod2_orgs = [
        make_ulid("org", 251),
        make_ulid("org", 252),
        make_ulid("org", 253),
    ];
    for oid in sample_pod1_orgs.iter() {
        cluster
            .seed_org_on_pod("pod_01", &tenant_1, oid, &firm1_owner, true)
            .await?;
        cluster
            .activate_direct_license(&rep_a, &tenant_1, &tenant_1, oid, &firm1_owner)
            .await?;
    }
    for oid in sample_pod2_orgs.iter() {
        cluster
            .seed_org_on_pod("pod_02", &tenant_1, oid, &firm1_owner, true)
            .await?;
        cluster
            .activate_direct_license(&rep_a, &tenant_1, &tenant_1, oid, &firm1_owner)
            .await?;
    }

    // Bulk-insert all 500 Firm 1 placement + grant + pool + radar rows in PostgreSQL CP.
    sqlx::query(
        "WITH nums AS (SELECT generate_series(1, 500) AS n) \
         INSERT INTO aifina_cp.cp_tenant_placement \
         (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state) \
         SELECT 'org_01J9Z8K4M2N6P8Q0R2S4' || lpad(n::text, 6, '0'), $1, \
                CASE WHEN n <= 250 THEN 'pod_01' ELSE 'pod_02' END, \
                CASE WHEN n <= 250 THEN 'pod_01' ELSE 'pod_02' END, \
                0, 1, 1, 'ACTIVE' \
         FROM nums ON CONFLICT (org_id) DO NOTHING",
    )
    .bind(&tenant_1)
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "WITH nums AS (SELECT generate_series(1, 500) AS n) \
         INSERT INTO aifina_cp.cp_partner_client_grant \
         (id, partner_firm_id, tenant_account_id, org_id, workspace_mode, funding_mode, engagement_epoch, staff_epoch_snapshot, status) \
         SELECT 'grt_01J9Z8K4M2N6P8Q0R2S4' || lpad(n::text, 6, '0'), $1, $2, \
                'org_01J9Z8K4M2N6P8Q0R2S4' || lpad(n::text, 6, '0'), \
                'COLLABORATIVE', 'direct', 1, 1, 'ACTIVE' \
         FROM nums ON CONFLICT (id) DO NOTHING",
    )
    .bind(&firm_1)
    .bind(&tenant_1)
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "WITH nums AS (SELECT generate_series(1, 500) AS n) \
         INSERT INTO aifina_cp.cp_partner_pool_assignment \
         (id, partner_firm_id, staff_id, pool_code, client_org_id, conveyor_role, \
          assignment_epoch, engagement_epoch, is_active) \
         SELECT 'pas_01J9Z8K4M2N6P8Q0R2S4' || lpad(n::text, 6, '0'), $1, $2, 'pool_main', \
                'org_01J9Z8K4M2N6P8Q0R2S4' || lpad(n::text, 6, '0'), \
                'PRIMARY_DOCS_OPERATOR', 1, 1, TRUE \
         FROM nums ON CONFLICT (id) DO NOTHING",
    )
    .bind(&firm_1)
    .bind(&staff_id)
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    sqlx::query(
        "WITH nums AS (SELECT generate_series(1, 500) AS n) \
         INSERT INTO aifina_cp.cp_partner_client_radar \
         (partner_firm_id, org_id, org_display_name, tax_regime_code, urgency_score, \
          source_hlc, signal_seq, bank_statement_lag_days, ens_free_saldo_minor, \
          unposted_edo_ocr_count, usn_20m_threshold_bps, month_close_step, preclose_light, mtd_uho_count) \
         SELECT $1, 'org_01J9Z8K4M2N6P8Q0R2S4' || lpad(n::text, 6, '0'), \
                'Client #' || n::text, 'USN_20M', (501 - n), \
                'hlc_000100', n, (n % 5), (100000 - (n % 5) * 10000), \
                (n % 7), 4200, (n % 12), \
                CASE WHEN n % 10 = 0 THEN 'RED' WHEN n % 3 = 0 THEN 'YELLOW' ELSE 'GREEN' END, \
                (n % 20) \
         FROM nums ON CONFLICT (partner_firm_id, org_id) DO NOTHING",
    )
    .bind(&firm_1)
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    // Seed an org for Firm 2 (must NEVER appear in Firm 1's radar).
    let firm2_org = make_ulid("org", 901);
    cluster
        .seed_org_on_pod("pod_01", &tenant_2, &firm2_org, &firm2_owner, true)
        .await?;
    cluster
        .seed_client_grant(&make_ulid("grt", 901), &firm_2, &tenant_2, &firm2_org, None)
        .await?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_client_radar \
         (partner_firm_id, org_id, org_display_name, tax_regime_code, urgency_score, \
          source_hlc, signal_seq, preclose_light) \
         VALUES ($1, $2, 'Firm2 Client', 'OSNO', 999, 'hlc_000100', 1, 'RED')",
    )
    .bind(&firm_2)
    .bind(&firm2_org)
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    // Verify radar signal upsert idempotency (duplicate & older HLC/seq ignored).
    let radar_repo = PgPartnerRadarRepository::new(cluster.cp_pool.clone());
    let dup_outcome = radar_repo
        .upsert_signal(&OrgRadarSignalV1 {
            partner_firm_id: firm_1.clone(),
            org_id: sample_pod1_orgs[0].clone(),
            org_display_name: "Dup".to_owned(),
            tax_regime_code: "USN_20M".to_owned(),
            source_hlc: "hlc_000100".to_owned(),
            signal_seq: 1,
            ens_free_saldo_minor: -999_999,
            fns_demand_min_workdays: Some(1),
            bank_statement_lag_days: 99,
            unposted_edo_ocr_count: 99,
            payroll_next_ens_due_on: None,
            usn_20m_threshold_bps: 9900,
            month_close_step: 5,
            preclose_light: PrecloseLight::Red,
            mtd_uho_count: 99,
            urgency_score: 9999,
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(dup_outcome, RadarUpsertOutcome::IgnoredStaleOrInactive);
    let old_outcome = radar_repo
        .upsert_signal(&OrgRadarSignalV1 {
            partner_firm_id: firm_1.clone(),
            org_id: sample_pod1_orgs[0].clone(),
            org_display_name: "Old".to_owned(),
            tax_regime_code: "USN_20M".to_owned(),
            source_hlc: "hlc_000050".to_owned(),
            signal_seq: 0,
            ens_free_saldo_minor: -888_888,
            fns_demand_min_workdays: Some(2),
            bank_statement_lag_days: 88,
            unposted_edo_ocr_count: 88,
            payroll_next_ens_due_on: None,
            usn_20m_threshold_bps: 8800,
            month_close_step: 4,
            preclose_light: PrecloseLight::Red,
            mtd_uho_count: 88,
            urgency_score: 8888,
        })
        .await
        .map_err(|e| e.to_string())?;
    assert_eq!(old_outcome, RadarUpsertOutcome::IgnoredStaleOrInactive);

    // Seed transitive CP partner delegation from staff_ident -> delegate_ident on sample_pod1_orgs[0].
    sqlx::query(
        "INSERT INTO aifina_cp.cp_partner_delegation \
         (id, partner_firm_id, org_id, from_identity_id, to_identity_id, \
          delegator_staff_epoch, delegator_assignment_epoch, delegator_engagement_epoch, expires_at) \
         VALUES ($1, $2, $3, $4, $5, 1, 1, 1, now() + INTERVAL '1 hour')",
    )
    .bind(make_ulid("del", 1))
    .bind(&firm_1)
    .bind(&sample_pod1_orgs[0])
    .bind(&staff_ident)
    .bind(&delegate_ident)
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    // Register sessions on Replica A (staff across pod_01 & pod_02 orgs + delegate) and Replica B (owners).
    let mut staff_assertions = Vec::new();
    for (idx, oid) in sample_pod1_orgs
        .iter()
        .chain(sample_pod2_orgs.iter())
        .enumerate()
    {
        let tok = format!("tok_staff_{idx}");
        let ses = make_ulid("ses", 100 + idx as u32);
        register_actor_session(
            &rep_a,
            &tok,
            &tenant_1,
            oid,
            &staff_ident,
            &ses,
            "builtin.chief_accountant",
            true,
            None,
        )?;
        let (st, hdr, _) =
            issue_assertion_header(addr_a, &tok, &firm_1, oid, "PRIMARY_DOCS_OPERATOR", 45).await?;
        assert_eq!(st, StatusCode::OK, "issue assertion failed for {oid}");
        staff_assertions.push((tok, hdr, oid.clone()));
    }
    register_actor_session(
        &rep_a,
        "tok_delegate_1",
        &tenant_1,
        &sample_pod1_orgs[0],
        &delegate_ident,
        &make_ulid("ses", 200),
        "builtin.accountant",
        false,
        None,
    )?;
    register_actor_session(
        &rep_b,
        "tok_firm1_owner",
        &tenant_1,
        &sample_pod1_orgs[0],
        &firm1_owner,
        &make_ulid("ses", 201),
        "builtin.owner",
        true,
        Some("hp_firm1_owner"),
    )?;
    register_actor_session(
        &rep_b,
        "tok_firm2_owner",
        &tenant_1,
        &firm2_org,
        &firm2_owner,
        &make_ulid("ses", 202),
        "builtin.owner",
        true,
        Some("hp_firm2_owner"),
    )?;

    // Positive control: prove pod_xact_counts increments on real pod_01 & pod_02 reads
    // (wait >500ms PGSTAT_MIN_INTERVAL so PG backends flush per-db xact counters to pg_stat_database).
    tokio::time::sleep(std::time::Duration::from_millis(550)).await;
    let (ctrl_p1_before, ctrl_p2_before) = cluster.pod_xact_counts().await?;
    let (st_c1, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        &staff_assertions[0].0,
        &[("X-Partner-Assertion", &staff_assertions[0].1)],
        None,
    )
    .await?;
    assert_eq!(st_c1, StatusCode::OK);
    let (st_c2, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        &staff_assertions[3].0,
        &[("X-Partner-Assertion", &staff_assertions[3].1)],
        None,
    )
    .await?;
    assert_eq!(st_c2, StatusCode::OK);
    tokio::time::sleep(std::time::Duration::from_millis(550)).await;
    let (ctrl_p1_after, ctrl_p2_after) = cluster.pod_xact_counts().await?;
    assert!(
        ctrl_p1_after > ctrl_p1_before && ctrl_p2_after > ctrl_p2_before,
        "positive control must observe pod SQL on pod_01 & pod_02"
    );

    // Cross-firm radar query MUST be rejected 403!
    let (st_xfirm, _) = http_req(
        addr_a,
        Method::GET,
        &format!("/api/v1/partner/radar?partnerFirmId={firm_2}&limit=50"),
        &staff_assertions[0].0,
        &[("X-Partner-Assertion", &staff_assertions[0].1)],
        None,
    )
    .await?;
    assert_eq!(st_xfirm, StatusCode::FORBIDDEN);

    // Refresh CP planner stats after bulk-seeding 500 orgs.
    sqlx::raw_sql(
        "ANALYZE aifina_cp.cp_partner_client_radar; \
         ANALYZE aifina_cp.cp_partner_client_grant; \
         ANALYZE aifina_cp.cp_partner_pool_assignment; \
         ANALYZE aifina_cp.cp_partner_staff;",
    )
    .execute(&cluster.su_cp)
    .await
    .map_err(|e| e.to_string())?;

    // Warm up radar endpoint (5 requests), then measure 30 warmed requests + exact pod SQL deltas.
    for _ in 0..5 {
        let (st, _) = http_req(
            addr_a,
            Method::GET,
            "/api/v1/partner/radar?limit=501",
            &staff_assertions[0].0,
            &[("X-Partner-Assertion", &staff_assertions[0].1)],
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }

    tokio::time::sleep(std::time::Duration::from_millis(550)).await;
    let (p1_before, p2_before) = cluster.pod_xact_counts().await?;
    let series = http_get_keepalive_series_us(
        addr_a,
        30,
        "/api/v1/partner/radar?limit=501",
        &staff_assertions[0].0,
        &[("X-Partner-Assertion", &staff_assertions[0].1)],
    )
    .await?;
    let mut latencies_us = Vec::with_capacity(series.len());
    for (st, val, rtt_us) in series {
        latencies_us.push(rtt_us);
        assert_eq!(st, StatusCode::OK, "radar failed: {val}");
        assert_eq!(val["limit"], 500);
        assert_eq!(val["count"], 500);
        let items = val["items"].as_array().ok_or("items not array")?;
        assert!(
            items.iter().all(|r| r["partnerFirmId"] == firm_1),
            "2nd-firm row leaked into Firm 1 radar"
        );
    }
    tokio::time::sleep(std::time::Duration::from_millis(550)).await;
    let (p1_after, p2_after) = cluster.pod_xact_counts().await?;
    let pod1_delta = p1_after - p1_before;
    let pod2_delta = p2_after - p2_before;
    let p95_us = compute_p95_us(&latencies_us);
    let p95_display = fmt_us_as_ms(p95_us);
    println!(
        "[P2.7 §4.1 METRIC] radar_samples=30 p95_ms={p95_display} pod_01_sql_delta={pod1_delta} pod_02_sql_delta={pod2_delta}"
    );
    assert_eq!(pod1_delta, 0, "radar MUST execute 0 SQL on pod_01");
    assert_eq!(pod2_delta, 0, "radar MUST execute 0 SQL on pod_02");
    assert!(
        p95_us < 80_000,
        "radar p95 {p95_display} ms exceeded 80 ms SLA"
    );

    // Unauthorized cross-firm revoke by Firm 2 owner MUST fail 403!
    let (st_unauth_rev, _) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/staff/{staff_id}/revoke-instant"),
        "tok_firm2_owner",
        &[("X-Human-Actor-Proof", "hp_firm2_owner")],
        Some(json!({ "partnerFirmId": firm_1, "reason": "CROSS_FIRM_ATTACK" })),
    )
    .await?;
    assert_eq!(st_unauth_rev, StatusCode::FORBIDDEN);

    // Transitive delegate succeeds BEFORE revoke.
    let (st_del_pre, _) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_delegate_1",
        &[],
        None,
    )
    .await?;
    assert_eq!(st_del_pre, StatusCode::OK);

    // Authorized instant revoke on Replica B -> measure cross-replica rejection on Replica A across pod_01 & pod_02!
    let t_revoke = Instant::now();
    let (st_rev, val_rev) = http_req(
        addr_b,
        Method::POST,
        &format!("/api/v1/partner/staff/{staff_id}/revoke-instant"),
        "tok_firm1_owner",
        &[("X-Human-Actor-Proof", "hp_firm1_owner")],
        Some(json!({ "partnerFirmId": firm_1, "reason": "STAFF_OFFBOARDED" })),
    )
    .await?;
    assert_eq!(st_rev, StatusCode::OK, "revoke failed: {val_rev}");

    let revoke_detected_us = loop {
        let (st, val) = http_req(
            addr_a,
            Method::GET,
            "/api/v1/org/current",
            &staff_assertions[0].0,
            &[("X-Partner-Assertion", &staff_assertions[0].1)],
            None,
        )
        .await?;
        if st == StatusCode::FORBIDDEN && val["code"] == "aifina.auth.partner_staff_revoked" {
            break t_revoke.elapsed().as_micros();
        }
        assert!(
            t_revoke.elapsed().as_millis() < 1000,
            "cross-replica revocation exceeded 1000 ms"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    };

    let mut handles = Vec::new();
    for (tok, hdr, _) in &staff_assertions {
        let t = tok.clone();
        let h = hdr.clone();
        handles.push(tokio::spawn(async move {
            http_req(
                addr_a,
                Method::GET,
                "/api/v1/org/current",
                &t,
                &[("X-Partner-Assertion", &h)],
                None,
            )
            .await
        }));
    }
    for h in handles {
        let (st, val) = h.await.map_err(|e| e.to_string())??;
        assert_eq!(st, StatusCode::FORBIDDEN, "expected 403 post-revoke: {val}");
        assert_eq!(val["code"], "aifina.auth.partner_staff_revoked");
    }

    // Transitive delegate MUST also be rejected 403!
    let (st_del_post, val_del_post) = http_req(
        addr_a,
        Method::GET,
        "/api/v1/org/current",
        "tok_delegate_1",
        &[],
        None,
    )
    .await?;
    assert_eq!(
        st_del_post,
        StatusCode::FORBIDDEN,
        "delegate: {val_del_post}"
    );
    assert_eq!(val_del_post["code"], "aifina.auth.partner_staff_revoked");

    let rev_display = fmt_us_as_ms(revoke_detected_us);
    println!("[P2.7 §4.1 METRIC] cross_replica_500org_revoke_ms={rev_display}");
    assert!(revoke_detected_us < 1_000_000);

    cancel_a.cancel();
    cancel_b.cancel();
    Ok(())
}
