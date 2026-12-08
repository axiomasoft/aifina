use super::*;

pub(super) async fn assert_zero_fanout(
    cluster: &PgPartnerCluster,
    addr_a: std::net::SocketAddr,
    firm_1: &str,
    staff_assertions: &[(String, String, String)],
) -> Result<(), String> {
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

    let before = cluster.pod_statement_counts().await?;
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
    let [pod1_delta, pod2_delta] = cluster.pod_statement_counts().await?.delta_since(&before)?;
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
    Ok(())
}
