//! Unit tests for I38 owner handover confirmation binding, Z96 negatives, and Z97 503 reporting.

use super::*;
use aifina_core::ProblemDetails;
use axum::http::StatusCode;

fn active_engagement() -> ActiveEngagementBinding {
    ActiveEngagementBinding {
        partner_firm_id: "firm_01J00000000000000000000001".to_owned(),
        grant_id: "grt_01J00000000000000000000001".to_owned(),
        engagement_epoch: 4,
    }
}

#[test]
fn z96_confirmation_binding_rejects_missing_spoofed_and_stale_engagement() {
    let active = active_engagement();

    // Empty body or missing confirmation denied before CommandBus.
    assert_eq!(
        validate_confirmation_and_binding(b"", Some(&active))
            .unwrap_err()
            .code,
        "aifina.partner.handover_confirmation_required"
    );
    assert_eq!(
        validate_confirmation_and_binding(br#"{"isVerifiedEio":true}"#, Some(&active))
            .unwrap_err()
            .code,
        "aifina.partner.handover_confirmation_required"
    );
    assert_eq!(
        validate_confirmation_and_binding(
            br#"{"confirmedByOwner":false,"isVerifiedEio":true}"#,
            Some(&active)
        )
        .unwrap_err()
        .code,
        "aifina.partner.handover_confirmation_required"
    );

    // Wrong intent rejected.
    assert_eq!(
        validate_confirmation_and_binding(
            br#"{"confirmedByOwner":true,"intent":"TRANSFER_DATA"}"#,
            Some(&active)
        )
        .unwrap_err()
        .code,
        "aifina.partner.handover_invalid_intent"
    );

    // Stale firm, grant, or engagement epoch -> 409 requiring fresh review.
    for stale in [
        br#"{"confirmedByOwner":true,"expectedPartnerFirmId":"firm_other"}"#.as_slice(),
        br#"{"confirmedByOwner":true,"expectedGrantId":"grt_other"}"#.as_slice(),
        br#"{"confirmedByOwner":true,"expectedEngagementEpoch":3}"#.as_slice(),
    ] {
        let err = validate_confirmation_and_binding(stale, Some(&active)).unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (409, "aifina.partner.handover_binding_stale")
        );
    }

    // Valid personal confirmation bound to exact active engagement succeeds.
    let ok = validate_confirmation_and_binding(
        br#"{"confirmedByOwner":true,"intent":"TERMINATE_PARTNER_HANDOVER","expectedPartnerFirmId":"firm_01J00000000000000000000001","expectedGrantId":"grt_01J00000000000000000000001","expectedEngagementEpoch":4,"isVerifiedEio":true}"#,
        Some(&active),
    )
    .expect("valid owner confirmation");
    assert!(ok.confirmed_by_owner);
    assert_eq!(ok.expected_engagement_epoch, Some(4));
}

#[test]
fn z97_unavailable_services_and_post_dispatch_separation() {
    for step in [
        "handover_repository",
        "axlic_issuer",
        "entitlement_snapshot",
        "handover_paused",
    ] {
        let (st, no_sup) = unavailable_response(
            "aifina.partner.service_unavailable",
            step,
            None,
            "missing dependency",
        );
        assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(no_sup["phase"], "before_dispatch");
        assert_eq!(no_sup["commandDispatched"], false);
        assert_eq!(no_sup["unavailableStep"], step);
        assert!(no_sup["supportChannel"].is_null());
        assert_eq!(no_sup["serviceNotice"], "support_unavailable_no_sla");

        let (_, with_sup) = unavailable_response(
            "aifina.partner.service_unavailable",
            step,
            Some("https://support.example/ticket"),
            "missing dependency",
        );
        assert_eq!(with_sup["supportChannel"], "https://support.example/ticket");
        assert_eq!(with_sup["serviceNotice"], "support_channel_available");
    }

    let prob =
        ProblemDetails::from_code("aifina.partner.backend", "saga interrupted").with_status(503);
    let (st, post) = post_dispatch_failure(&prob, "h4-key");
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(post["phase"], "after_dispatch");
    assert_eq!(post["commandDispatched"], true);
    assert_eq!(post["lastConfirmedStep"], "command_receipt_registered");
    assert_eq!(post["idempotencyKey"], "h4-key");
}
