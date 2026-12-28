use super::*;

pub(super) async fn assert_independent_signing(
    state: &ApiState,
    addr: SocketAddr,
    org_beta: &OrgId,
) -> Result<(), String> {
    // 4. ClientDirectEgressPolicy blocks routing independent entity through foreign corporate tunnel.
    let (st_foreign_tun, _, val_foreign_tun) = http_call(
        addr,
        Method::POST,
        "/api/v1/statutory/reports/submit",
        "tok_owner_solo",
        Some("art86_foreign_tunnel_0123456789a"),
        Some("hproof_owner_valid_001"),
        Some(json!({
            "declarationCode": "KND_1151001",
            "egressMode": "shared_corporate_tunnel",
            "tunnelOwnerEntityId": org_beta.as_str()
        })),
    )
    .await?;
    assert_eq!(st_foreign_tun, StatusCode::FORBIDDEN);
    assert_eq!(
        val_foreign_tun["code"].as_str(),
        Some("aifina.auth.tax_hygiene_cross_inn_ban")
    );

    // 5. LIVE HTTP signing records treasurer fingerprint and emits `TaxHygieneAdvisorySignal`
    //    automatically on the 2nd independent-entity signature.
    let shared_fp = "ip:198.51.100.42|dev:fp_live_treasurer_01";
    let (st_s1, hdrs_s1, _, val_s1) = http_call_with_headers(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        "tok_owner_solo",
        Some("art86_live_sign_alpha_0123456789"),
        Some("hproof_owner_valid_001"),
        &[("X-Client-Fingerprint", shared_fp)],
        Some(json!({
            "governanceMode": "SOLO_FASTTRACK",
            "targets": [
                { "documentId": "pay_1", "documentKind": "payment_order", "inn": "7707083893" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_s1, StatusCode::CREATED, "alpha sign failed: {val_s1}");
    assert!(hdrs_s1.get("X-Tax-Hygiene-Advisory").is_none());

    let (st_s2, hdrs_s2, _, val_s2) = http_call_with_headers(
        addr,
        Method::POST,
        "/api/v1/bank/payment-orders/batch-sign",
        "tok_beta_owner",
        Some("art86_live_sign_beta_0123456789a"),
        Some("hproof_beta_valid_001"),
        &[("X-Client-Fingerprint", shared_fp)],
        Some(json!({
            "governanceMode": "SOLO_FASTTRACK",
            "targets": [
                { "documentId": "pay_b1", "documentKind": "payment_order", "inn": "7728168971" }
            ]
        })),
    )
    .await?;
    assert_eq!(st_s2, StatusCode::CREATED, "beta sign failed: {val_s2}");
    assert_eq!(
        hdrs_s2
            .get("X-Tax-Hygiene-Advisory")
            .and_then(|v| v.to_str().ok()),
        Some("aifina.tax_hygiene.treasurer_ip_overlap"),
        "live HTTP signing across two independent entities from same device must emit owner advisory header"
    );
    let advisories = state.tax_hygiene_advisories();
    assert!(
        advisories.iter().any(
            |s| s.signal_code == "aifina.tax_hygiene.treasurer_ip_overlap"
                && s.overlapping_inns.len() == 2
        ),
        "live HTTP signing must record TaxHygieneAdvisorySignal in ApiState: {advisories:?}"
    );
    Ok(())
}
