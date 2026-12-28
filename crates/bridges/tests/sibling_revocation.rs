//! Unit and contract tests for Standard Webhooks 1.0 sibling session revocation (`C36d`, `Z281`).

use aifina_bridges::sibling::revocation::{
    DEFAULT_REVOCATION_ENDPOINT_PROFILE, GrantScopeKey, GrantVersionState, RevocationLedger,
    RevocationStatus, RevocationVerifierPolicy, SESSION_REVOKED_EVENT_TYPE,
    SESSION_REVOKED_SCHEMA_VERSION, SharedRevocationState, WebhookHeaders, sign_webhook_body,
    verify_revocation_status_read, verify_revocation_webhook,
};
use serde_json::{Value, json};

const SECRET: &[u8] = b"whsec_test_c36d_signing_secret_01";
const NOW: i64 = 1_800_000_000;
const ACCOUNT_A: &str = "01963a80-7c10-7000-8000-112233445566";
const ACCOUNT_B: &str = "01963a80-7c10-7000-8000-999999999999";
const COMPANY_A: &str = "01963a80-7c10-7000-8000-aabbccddeeff";
const COMPANY_B: &str = "01963a80-7c10-7000-8000-bbbbbbbbbbbb";
const INSTALL_A: &str = "01963a80-7c10-7000-8000-000000000333";
const INSTALL_B: &str = "01963a80-7c10-7000-8000-000000000444";
const USER_EXT: &str = "01963a80-7c10-7000-8000-000000000777";
const USER_INTERNAL: &str = "usr_01J00000000000000000000001";
const ROLE: &str = "role_chief_accountant";

fn policy() -> RevocationVerifierPolicy {
    let mut p = RevocationVerifierPolicy::new(SECRET);
    p.trust_installation(INSTALL_A, ACCOUNT_A);
    p.trust_installation(INSTALL_B, ACCOUNT_B);
    p
}

fn event_json(event_id: &str, reason: &str) -> Value {
    json!({
        "event_id": event_id,
        "event_type": SESSION_REVOKED_EVENT_TYPE,
        "schema_version": SESSION_REVOKED_SCHEMA_VERSION,
        "account_id": ACCOUNT_A,
        "actor_user_id": USER_EXT,
        "app_slug": "aifina",
        "installed_app_id": INSTALL_A,
        "reason_code": reason,
        "min_valid_app_seat_epoch": 6,
        "min_valid_role_epoch": 1,
        "rev_epoch": 1,
        "policy_epoch": 4,
        "occurred_at": "2026-12-26T12:00:00Z"
    })
}

fn signed_parts(event_id: &str, body: &[u8], ts: i64) -> (String, String, String) {
    let wid = format!("msg_{event_id}");
    let sig = sign_webhook_body(SECRET, &wid, ts, body);
    (wid, ts.to_string(), sig)
}

fn base_grant_key(account_id: &str, company_id: &str) -> GrantScopeKey {
    GrantScopeKey {
        account_id: account_id.to_owned(),
        company_id: company_id.to_owned(),
        actor_id: USER_INTERNAL.to_owned(),
        active_role_id: ROLE.to_owned(),
    }
}

fn base_grant(installed_app_id: &str) -> GrantVersionState {
    GrantVersionState {
        installed_app_id: installed_app_id.to_owned(),
        external_actor_user_id: Some(USER_EXT.to_owned()),
        mapping_version: 3,
        assignment_epoch: 7,
        seat_allocation_id: "seat_s6".to_owned(),
        seat_epoch: 6,
        role_epoch: 1,
        app_grant_epoch: 1,
        rev_epoch: 1,
        sibling_policy_epoch: 4,
        aifina_policy_epoch: Some(7),
        revoked: false,
    }
}

#[test]
fn verifies_signed_webhook_and_rejects_untrusted_source_tampering_and_zero_epochs() {
    let pol = policy();
    let eid = "01963a80-7c10-7000-8000-00000000e001";
    let body = serde_json::to_vec(&event_json(eid, "role_revoked")).unwrap();
    let (wid, ts, sig) = signed_parts(eid, &body, NOW);
    let ok_headers = WebhookHeaders {
        profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
        webhook_id: Some(&wid),
        webhook_timestamp: Some(&ts),
        webhook_signature: Some(&sig),
    };
    let (ev, digest) = verify_revocation_webhook(ok_headers, &body, &pol, NOW).unwrap();
    assert_eq!(ev.event_id, eid);
    assert_eq!(digest.len(), 64);

    // Wrong source profile -> 401
    let mut h = ok_headers;
    h.profile = Some("untrusted_profile");
    assert_eq!(
        verify_revocation_webhook(h, &body, &pol, NOW)
            .unwrap_err()
            .status,
        401
    );

    // Wrong signature -> 401
    let mut h = ok_headers;
    h.webhook_signature = Some("v1,AAAA");
    assert_eq!(
        verify_revocation_webhook(h, &body, &pol, NOW)
            .unwrap_err()
            .status,
        401
    );

    // Timestamp outside skew -> 401
    let (wid_old, ts_old, sig_old) = signed_parts(eid, &body, NOW - 301);
    let stale_h = WebhookHeaders {
        profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
        webhook_id: Some(&wid_old),
        webhook_timestamp: Some(&ts_old),
        webhook_signature: Some(&sig_old),
    };
    assert_eq!(
        verify_revocation_webhook(stale_h, &body, &pol, NOW)
            .unwrap_err()
            .status,
        401
    );

    // webhook-id mismatch vs payload event_id -> 401
    let other_id = "01963a80-7c10-7000-8000-00000000e099";
    let (wid_m, ts_m, sig_m) = signed_parts(other_id, &body, NOW);
    let mismatch_h = WebhookHeaders {
        profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
        webhook_id: Some(&wid_m),
        webhook_timestamp: Some(&ts_m),
        webhook_signature: Some(&sig_m),
    };
    assert_eq!(
        verify_revocation_webhook(mismatch_h, &body, &pol, NOW)
            .unwrap_err()
            .status,
        401
    );

    // Unknown installation / account mismatch -> 403
    let mut wrong_acc = event_json(eid, "role_revoked");
    wrong_acc["account_id"] = json!(ACCOUNT_B);
    let wa_body = serde_json::to_vec(&wrong_acc).unwrap();
    let (wid_a, ts_a, sig_a) = signed_parts(eid, &wa_body, NOW);
    assert_eq!(
        verify_revocation_webhook(
            WebhookHeaders {
                profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
                webhook_id: Some(&wid_a),
                webhook_timestamp: Some(&ts_a),
                webhook_signature: Some(&sig_a),
            },
            &wa_body,
            &pol,
            NOW,
        )
        .unwrap_err()
        .status,
        403
    );

    // Zero epoch -> 401 (erp_sdk_integrations::sibling::invalid)
    let mut zero_ep = event_json(eid, "role_revoked");
    zero_ep["min_valid_role_epoch"] = json!(0);
    let z_body = serde_json::to_vec(&zero_ep).unwrap();
    let (wid_z, ts_z, sig_z) = signed_parts(eid, &z_body, NOW);
    assert_eq!(
        verify_revocation_webhook(
            WebhookHeaders {
                profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
                webhook_id: Some(&wid_z),
                webhook_timestamp: Some(&ts_z),
                webhook_signature: Some(&sig_z),
            },
            &z_body,
            &pol,
            NOW,
        )
        .unwrap_err()
        .status,
        401
    );

    // Unknown field injection -> 401 (erp_sdk_integrations::sibling::invalid)
    let mut injected = event_json(eid, "role_revoked");
    injected["command"] = json!("post_entry");
    let inj_body = serde_json::to_vec(&injected).unwrap();
    let (wid_i, ts_i, sig_i) = signed_parts(eid, &inj_body, NOW);
    assert_eq!(
        verify_revocation_webhook(
            WebhookHeaders {
                profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
                webhook_id: Some(&wid_i),
                webhook_timestamp: Some(&ts_i),
                webhook_signature: Some(&sig_i),
            },
            &inj_body,
            &pol,
            NOW,
        )
        .unwrap_err()
        .status,
        401
    );

    // Status read HMAC check
    let (rwid, rts, rsig) = signed_parts(eid, b"", NOW);
    assert!(
        verify_revocation_status_read(
            WebhookHeaders {
                profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
                webhook_id: Some(&rwid),
                webhook_timestamp: Some(&rts),
                webhook_signature: Some(&rsig),
            },
            eid,
            &pol,
            NOW,
        )
        .is_ok()
    );
    assert_eq!(
        verify_revocation_status_read(
            WebhookHeaders {
                profile: Some(DEFAULT_REVOCATION_ENDPOINT_PROFILE),
                webhook_id: Some(&rwid),
                webhook_timestamp: Some(&rts),
                webhook_signature: Some("v1,BBBB"),
            },
            eid,
            &pol,
            NOW,
        )
        .unwrap_err()
        .status,
        401
    );
}

#[test]
fn z281_clean_copy_revocations_idempotency_conflict_late_event_and_uncertainty() {
    let pol = policy();

    // 1. role_revoked: old role_epoch=1 revoked, neighbor account untouched, new role_epoch=2 preserved
    let mut ledger = RevocationLedger::default();
    let k_a = base_grant_key(ACCOUNT_A, COMPANY_A);
    let k_b = base_grant_key(ACCOUNT_B, COMPANY_B);
    ledger.upsert_grant(k_a.clone(), base_grant(INSTALL_A));
    ledger.upsert_grant(k_b.clone(), base_grant(INSTALL_B));

    let mut ev_role = event_json("01963a80-7c10-7000-8000-00000000e011", "role_revoked");
    ev_role["min_valid_role_epoch"] = json!(2);
    let ev_role = serde_json::from_value(ev_role).unwrap();
    let r1 = ledger.apply(&ev_role, "aa".repeat(32), NOW).unwrap();
    assert_eq!(r1.status, RevocationStatus::Applied);
    assert_eq!(r1.affected_grants, 1);
    assert!(!r1.duplicate);
    assert!(
        ledger
            .check_grant_allowed(&k_a, &base_grant(INSTALL_A))
            .is_err()
    );
    assert!(
        ledger
            .check_grant_allowed(&k_b, &base_grant(INSTALL_B))
            .is_ok()
    );

    // Duplicate delivery returns stored receipt without mutating twice
    let r1_dup = ledger.apply(&ev_role, "aa".repeat(32), NOW + 5).unwrap();
    assert!(r1_dup.duplicate);
    assert_eq!(r1_dup.applied_at_unix, NOW);
    assert_eq!(ledger.applied_event_count(), 1);

    // Same event_id with different payload digest -> 409 conflict
    assert_eq!(
        ledger
            .apply(&ev_role, "bb".repeat(32), NOW + 6)
            .unwrap_err()
            .status,
        409
    );

    // New grant with role_epoch=2 passes and late revocation event (role_epoch<2) does not revoke it
    let mut new_grant = base_grant(INSTALL_A);
    new_grant.role_epoch = 2;
    assert!(ledger.check_grant_allowed(&k_a, &new_grant).is_ok());
    ledger.upsert_grant(k_a.clone(), new_grant.clone());

    let mut late_ev = event_json("01963a80-7c10-7000-8000-00000000e012", "role_revoked");
    late_ev["min_valid_role_epoch"] = json!(2);
    let late_r = ledger
        .apply(
            &serde_json::from_value(late_ev).unwrap(),
            "cc".repeat(32),
            NOW + 10,
        )
        .unwrap();
    assert_eq!(late_r.status, RevocationStatus::SupersededByNewerGrant);
    assert_eq!(late_r.affected_grants, 0);
    assert_eq!(late_r.preserved_newer_grants, 1);
    assert!(ledger.check_grant_allowed(&k_a, &new_grant).is_ok());

    // 2. seat_revoked: old seat_epoch=6 revoked, new seat_epoch=7 preserved
    let mut seat_ledger = RevocationLedger::default();
    seat_ledger.upsert_grant(k_a.clone(), base_grant(INSTALL_A));
    let mut ev_seat = event_json("01963a80-7c10-7000-8000-00000000e021", "seat_revoked");
    ev_seat["min_valid_app_seat_epoch"] = json!(7);
    let rs = seat_ledger
        .apply(
            &serde_json::from_value(ev_seat).unwrap(),
            "dd".repeat(32),
            NOW,
        )
        .unwrap();
    assert_eq!(rs.status, RevocationStatus::Applied);
    assert!(
        seat_ledger
            .check_grant_allowed(&k_a, &base_grant(INSTALL_A))
            .is_err()
    );
    let mut new_seat = base_grant(INSTALL_A);
    new_seat.seat_epoch = 7;
    assert!(seat_ledger.check_grant_allowed(&k_a, &new_seat).is_ok());

    // 3. app_uninstalled: old app_grant_epoch=1 revoked, reinstalled app_grant_epoch=2 preserved, neighbor untouched
    let mut inst_ledger = RevocationLedger::default();
    inst_ledger.upsert_grant(k_a.clone(), base_grant(INSTALL_A));
    inst_ledger.upsert_grant(k_b.clone(), base_grant(INSTALL_B));
    let mut ev_inst = event_json("01963a80-7c10-7000-8000-00000000e031", "app_uninstalled");
    ev_inst["app_grant_epoch"] = json!(2);
    let ri = inst_ledger
        .apply(
            &serde_json::from_value(ev_inst).unwrap(),
            "ee".repeat(32),
            NOW,
        )
        .unwrap();
    assert_eq!(ri.affected_grants, 1);
    assert!(
        inst_ledger
            .check_grant_allowed(&k_a, &base_grant(INSTALL_A))
            .is_err()
    );
    assert!(
        inst_ledger
            .check_grant_allowed(&k_b, &base_grant(INSTALL_B))
            .is_ok()
    );
    let mut reinstalled = base_grant(INSTALL_A);
    reinstalled.app_grant_epoch = 2;
    assert!(inst_ledger.check_grant_allowed(&k_a, &reinstalled).is_ok());

    // 4. mapping_revoked (m3): m3 revoked, m4 preserved; aifina_policy_epoch stays 7 (c4 != p7)
    let mut map_ledger = RevocationLedger::default();
    map_ledger.upsert_grant(k_a.clone(), base_grant(INSTALL_A));
    let mut ev_map = event_json("01963a80-7c10-7000-8000-00000000e041", "mapping_revoked");
    ev_map["mapping_version"] = json!(3);
    ev_map["policy_epoch"] = json!(4);
    let rm = map_ledger
        .apply(
            &serde_json::from_value(ev_map).unwrap(),
            "ff".repeat(32),
            NOW,
        )
        .unwrap();
    assert_eq!(rm.affected_grants, 1);
    assert!(
        map_ledger
            .check_grant_allowed(&k_a, &base_grant(INSTALL_A))
            .is_err()
    );
    let mut m4 = base_grant(INSTALL_A);
    m4.mapping_version = 4;
    assert_eq!(m4.aifina_policy_epoch, Some(7));
    assert!(map_ledger.check_grant_allowed(&k_a, &m4).is_ok());

    // 5. Uncertain state fails closed with 503 until cleared
    let shared = SharedRevocationState::default();
    shared.configure_policy(pol).unwrap();
    shared.set_uncertain(ACCOUNT_A, INSTALL_A, true);
    assert_eq!(
        shared.check_grant_allowed(&k_a, &m4).unwrap_err().status,
        503
    );
    shared.set_uncertain(ACCOUNT_A, INSTALL_A, false);
    assert!(shared.check_grant_allowed(&k_a, &m4).is_ok());
}
