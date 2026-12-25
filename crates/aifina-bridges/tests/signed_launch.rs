//! Signed launch profile and key rotation.
#[path = "support/launch.rs"]
mod launch;
use aifina_bridges::{
    flexcrm,
    sibling::{DELEGATED_READ_PROFILE_V1, body_sha256_hex, verify},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use launch::{claims, sign};
use serde_json::json;

#[test]
fn conflicting_minimum_aliases_fail_closed() {
    let mut c = claims("conflict", 100);
    c["iss"] = json!(flexcrm::ISSUER);
    c["aifina_epoch_min"] = json!(41);
    c["target_epoch_min"] = json!(43);
    let keys = [(
        "old".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    )]
    .into();
    let err = verify(&sign("old", 7, &c).unwrap(), &keys, &flexcrm::policy(), 100)
        .err()
        .expect("two minimum epochs");
    assert_eq!(err.code, "axioma.auth.unauthenticated");
}

#[test]
fn profile_admits_only_current_keys_and_trusted_issuer() {
    type KeyRing = &'static [(&'static str, u8)];
    const EXPECT: &[(KeyRing, &str, u8, bool)] = &[
        (&[("old", 7)], "old", 7, true),
        (&[("old", 7)], "new", 8, false),
        (&[("old", 7), ("new", 8)], "old", 7, true),
        (&[("old", 7), ("new", 8)], "new", 8, true),
        (&[("new", 8)], "old", 7, false),
        (&[("new", 8)], "new", 8, true),
        (&[("new", 8)], "unknown", 8, false),
        (&[("new", 8)], "new", 7, false),
    ];
    for &(ring, kid, seed, allowed) in EXPECT {
        let keys = ring
            .iter()
            .map(|&(id, key)| {
                (
                    id.to_owned(),
                    SigningKey::from_bytes(&[key; 32]).verifying_key(),
                )
            })
            .collect();
        let mut c = claims("profile", 100);
        c["iss"] = json!(flexcrm::ISSUER);
        c.as_object_mut().unwrap().remove("sibling_policy_epoch");
        c["crm_policy_epoch"] = json!(17);
        c["target_policy_epoch"] = json!(42);
        let token = sign(kid, seed, &c).unwrap();
        let result = verify(&token, &keys, &flexcrm::policy(), 110);
        if allowed {
            let launch = result.unwrap();
            assert_eq!(launch.claims().sibling_policy_epoch, 17);
            assert_eq!(launch.claims().aifina_policy_epoch, Some(42));
            launch.check_epoch(42).unwrap();
            assert_eq!(
                launch.check_epoch(43).unwrap_err().code,
                "axioma.auth.policy_epoch_stale"
            );
            assert_eq!(
                verify(&token, &keys, &Default::default(), 110)
                    .err()
                    .unwrap()
                    .code,
                "axioma.auth.unauthenticated"
            );
        } else {
            assert_eq!(result.err().unwrap().code, "axioma.auth.unauthenticated");
        }
    }
}

#[test]
fn f1_delegated_read_binding_enforces_method_target_body_and_rejects_crm_tickets() {
    let keys = [(
        "old".into(),
        SigningKey::from_bytes(&[7; 32]).verifying_key(),
    )]
    .into();
    let policy = flexcrm::policy();
    let deal_path = "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices";
    let empty_hash = body_sha256_hex(b"");

    let mut f1 = claims("f1-get-1", 100);
    f1["iss"] = json!(flexcrm::ISSUER);
    f1["sibling_policy_epoch"] = json!(4);
    f1["aifina_policy_epoch"] = json!(7);
    f1["request_binding"] = json!({
        "profile": DELEGATED_READ_PROFILE_V1,
        "method": "GET",
        "operation": "deals.invoices.list",
        "target": deal_path,
        "body_sha256": empty_hash,
        "mapping_version": 3,
        "assignment_epoch": 7,
        "seat_allocation_id": "seat_alloc_s6",
        "seat_epoch": 6
    });
    let token = sign("old", 7, &f1).unwrap();
    let launch = verify(&token, &keys, &policy, 110).unwrap();
    assert!(launch.request_binding().is_some());
    launch.check_epoch(7).unwrap();
    launch.check_sibling_epoch(4).unwrap();
    assert_eq!(
        launch.check_sibling_epoch(5).unwrap_err().code,
        "axioma.auth.policy_epoch_stale"
    );
    launch
        .verify_request_binding("GET", deal_path, deal_path, b"")
        .unwrap();

    // Method, target, query, body, and write/MCP mismatches fail closed with 403.
    for (method, path, target, body) in [
        ("POST", deal_path, deal_path, b"" as &[u8]),
        (
            "GET",
            deal_path,
            "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000da/invoices?cursor=x",
            b"",
        ),
        (
            "GET",
            "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000db/invoices",
            "/api/v1/seams/sibling/deals/01963a80-7c10-7000-8000-0000000000db/invoices",
            b"",
        ),
        ("GET", deal_path, deal_path, b"{\"tampered\":true}"),
        ("POST", "/mcp/v1", "/mcp/v1", b"{}"),
    ] {
        let err = launch
            .verify_request_binding(method, path, target, body)
            .unwrap_err();
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, "axioma.auth.permission_denied")
        );
    }

    // Even a token explicitly signed for POST create-invoice is rejected in F1 profile.
    let mut f1_write = f1.clone();
    f1_write["jti"] = json!("f1-post-create");
    f1_write["request_binding"]["method"] = json!("POST");
    f1_write["request_binding"]["body_sha256"] = json!(body_sha256_hex(b"{}"));
    let write_launch = verify(&sign("old", 7, &f1_write).unwrap(), &keys, &policy, 110).unwrap();
    let err = write_launch
        .verify_request_binding("POST", deal_path, deal_path, b"{}")
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (403, "axioma.auth.permission_denied")
    );

    // Allowlisted read-only POST (grid-window) matches exact body hash and rejects tampered body.
    let grid_path = "/api/v1/seams/sibling/invoice/grid-window";
    let grid_body = br#"{"dealUuid":"01963a80-7c10-7000-8000-0000000000da","limit":50}"#;
    let mut f1_grid = f1.clone();
    f1_grid["jti"] = json!("f1-grid-1");
    f1_grid["request_binding"]["method"] = json!("POST");
    f1_grid["request_binding"]["operation"] = json!("invoice.grid_window");
    f1_grid["request_binding"]["target"] = json!(grid_path);
    f1_grid["request_binding"]["body_sha256"] = json!(body_sha256_hex(grid_body));
    let grid_launch = verify(&sign("old", 7, &f1_grid).unwrap(), &keys, &policy, 110).unwrap();
    grid_launch
        .verify_request_binding("POST", grid_path, grid_path, grid_body)
        .unwrap();
    assert_eq!(
        grid_launch
            .verify_request_binding("POST", grid_path, grid_path, b"{}")
            .unwrap_err()
            .code,
        "axioma.auth.permission_denied"
    );

    // Direct CRM launch ticket (60s, flexcrm.sibling.launch+jwt) and OBO token (900s, at+jwt) are rejected.
    let signer = SigningKey::from_bytes(&[7; 32]);
    for (typ, ttl, aud) in [
        (
            "flexcrm.sibling.launch+jwt",
            60,
            "https://aifina.internal.flex1.ru",
        ),
        ("at+jwt", 900, "https://aifina.internal.flex1.ru"),
    ] {
        let header = json!({"alg": "EdDSA", "kid": "old", "typ": typ});
        let payload = json!({
            "iss": "https://identity.flex1.ru",
            "sub": "01963a80-7c10-7000-8000-998877665544",
            "aud": aud,
            "jti": format!("direct-{ttl}"),
            "iat": 100,
            "exp": 100 + ttl
        });
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&header).unwrap()),
            URL_SAFE_NO_PAD.encode(serde_json::to_vec(&payload).unwrap())
        );
        let sig = URL_SAFE_NO_PAD.encode(signer.sign(signing_input.as_bytes()).to_bytes());
        let raw_jwt = format!("{signing_input}.{sig}");
        let err = verify(&raw_jwt, &keys, &policy, 110).err().unwrap();
        assert_eq!(
            (err.status, err.code.as_str()),
            (401, "axioma.auth.unauthenticated")
        );
    }

    // Legacy non-F1 confirmation stays unaffected (request_binding = None).
    let mut legacy = claims("legacy-1", 100);
    legacy["iss"] = json!(flexcrm::ISSUER);
    let legacy_launch = verify(&sign("old", 7, &legacy).unwrap(), &keys, &policy, 110).unwrap();
    assert!(legacy_launch.request_binding().is_none());
    assert!(
        legacy_launch
            .verify_request_binding("POST", deal_path, deal_path, b"{}")
            .unwrap()
            .is_none()
    );

    // Z259 / C15C-B1: unknown or zero policy versions in F1 tokens fail closed with 401.
    let valid_f1 = || {
        let mut c = claims("f1-valid-base", 100);
        c["iss"] = json!(flexcrm::ISSUER);
        c["sibling_policy_epoch"] = json!(4);
        c["aifina_policy_epoch"] = json!(7);
        c["request_binding"] = json!({
            "profile": DELEGATED_READ_PROFILE_V1,
            "method": "GET",
            "operation": "deals.invoices.list",
            "target": deal_path,
            "body_sha256": body_sha256_hex(b""),
            "mapping_version": 3,
            "assignment_epoch": 7,
            "seat_allocation_id": "seat_s6",
            "seat_epoch": 6
        });
        c
    };

    let mut zero_c = valid_f1();
    zero_c["sibling_policy_epoch"] = json!(0);
    let mut zero_p = valid_f1();
    zero_p["aifina_policy_epoch"] = json!(0);
    let mut missing_p = valid_f1();
    missing_p
        .as_object_mut()
        .unwrap()
        .remove("aifina_policy_epoch");
    let mut min_p = valid_f1();
    min_p.as_object_mut().unwrap().remove("aifina_policy_epoch");
    min_p["aifina_epoch_min"] = json!(7);

    // C15C-B3: invalid request_binding fields fail closed with 401.
    let mut null_binding = valid_f1();
    null_binding["request_binding"] = json!(null);
    let mut bad_profile = valid_f1();
    bad_profile["request_binding"]["profile"] = json!("f2_read_v1");
    let mut zero_mapping = valid_f1();
    zero_mapping["request_binding"]["mapping_version"] = json!(0);
    let mut zero_assignment = valid_f1();
    zero_assignment["request_binding"]["assignment_epoch"] = json!(0);
    let mut zero_seat = valid_f1();
    zero_seat["request_binding"]["seat_epoch"] = json!(0);
    let mut blank_seat_id = valid_f1();
    blank_seat_id["request_binding"]["seat_allocation_id"] = json!("   ");
    let mut bad_hash = valid_f1();
    bad_hash["request_binding"]["body_sha256"] = json!("NOT-A-VALID-SHA256");
    let mut upper_hash = valid_f1();
    upper_hash["request_binding"]["body_sha256"] = json!(body_sha256_hex(b"").to_uppercase());

    for invalid_case in [
        zero_c,
        zero_p,
        missing_p,
        min_p,
        null_binding,
        bad_profile,
        zero_mapping,
        zero_assignment,
        zero_seat,
        blank_seat_id,
        bad_hash,
        upper_hash,
    ] {
        let err = verify(&sign("old", 7, &invalid_case).unwrap(), &keys, &policy, 110)
            .err()
            .unwrap();
        assert_eq!(
            (err.status, err.code.as_str()),
            (401, "axioma.auth.unauthenticated")
        );
    }
}
