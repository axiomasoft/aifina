//! PostgreSQL license activation, account binding, and envelope monotonicity.
//! - Cross-account `.axlic` placement check on activation
//! - CP conflict quarantine propagated to pod + lagging pod rejects CP `StaleRejected`
//! - Direct `EntitlementPort::activate_offline_axlic` rejected fail-closed (`403`)
//! - `tarifflerPolicyEpoch` monotonicity (`409 axioma.license.stale_policy_epoch`)
//! - Production `ApiState` uses PG-backed PII vault & fail-closed production flag

use std::sync::Arc;
use std::sync::atomic::Ordering;

use aifina_core::{TenantId, canonicalize_jcs_bytes};
use aifina_licensing::{
    PlaneAState, TrustedKeyRing, compile_axlic_schema_validator, parse_and_verify_axlic,
};
use aifina_ports::EntitlementPort as _;
use aifina_store_pg::licensing::state_cp::apply_envelope_to_cp;
use aifina_store_pg::{TenantAccountRecord, TenantPodRepo};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use ed25519_dalek::{Signer as _, SigningKey};
use hyper::{Method, StatusCode};
use serde_json::{Value, json};

use super::fixtures::{
    EntitlementPgHarness, TEST_AXLIC_KEY_ID, TEST_AXLIC_SEED, build_signed_axlic, http_call,
    iso_from_epoch, now_utc_secs,
};

pub(super) fn build_custom_axlic(
    account_id: &str,
    seq: i64,
    policy_epoch: i64,
    expires_at: Option<&str>,
    paid_through_period: Option<&str>,
    slots: &[&str],
    onprem_hw: Option<(&str, Value)>,
) -> Result<Value, String> {
    let sk = SigningKey::from_bytes(&TEST_AXLIC_SEED);
    let (contour, instance_id, hw_binding) = match onprem_hw {
        Some((inst, hw)) => ("onprem_enterprise", json!(inst), hw),
        None => ("smb_team", Value::Null, Value::Null),
    };
    let payload = json!({
        "schema": "axioma.entitlement.envelope.v1",
        "productCode": aifina_licensing::PRODUCT_CODE,
        "envelopeId": format!("env_01J000000000000000000008{:02}", seq.rem_euclid(90)),
        "envelopeSeq": seq,
        "accountId": account_id,
        "issuedAt": "2026-01-01T00:00:00Z",
        "planeAInstance": {
            "contour": contour,
            "instanceId": instance_id,
            "leaseMode": if expires_at.is_some() { "annual_subscription" } else { "perpetual" },
            "expiresAt": expires_at,
            "paidThroughPeriod": paid_through_period,
            "graceDays": 14,
            "warnBeforeDays": 14,
            "monotonicClockAnchorEpochSec": 1_700_000_000i64,
            "hwBinding": hw_binding
        },
        "planeBRegcontent": {
            "channels": ["stable"],
            "updatesUntil": "2029-12-31T23:59:59Z",
            "lawWatchDeltasEnabled": true,
            "tksSubmissionProvider": "astral_oem_primary",
            "tksSubmissionOrgsQuota": 10,
            "stalePackReadWriteAllowed": true
        },
        "planeCTariffler": {
            "assignmentRevisionId": format!("trf_rev_01J000000000000000000008{:02}", seq.rem_euclid(90)),
            "tarifflerPolicyEpoch": policy_epoch,
            "fundingMode": "direct",
            "activeSlots": slots,
            "airgapLocalAiEd25519Pub": null,
            "quotas": {
                "maxActiveOrgs": 5,
                "maxConcurrentSeats": 10,
                "maxStorageBytes": "10737418240",
                "monthlyAiCreditsMinor": "100000"
            }
        }
    });
    let p_bytes = canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
    let sig = B64_STANDARD.encode(sk.sign(&p_bytes).to_bytes());
    Ok(json!({
        "envelopeVersion": 1,
        "keyId": TEST_AXLIC_KEY_ID,
        "payload": payload,
        "signatureEd25519": sig
    }))
}

#[tokio::test]
async fn license_activation_enforces_account_binding_conflict_quarantine_and_policy_epoch()
-> Result<(), String> {
    let h = EntitlementPgHarness::start("aifina_p26_r2_sec").await?;
    let (state, addr) = h.boot_server().await?;
    let now_s = now_utc_secs();
    let store = Arc::clone(state.entitlement_store.as_ref().ok_or("missing store")?);

    // Major 4: Production ApiState is PG-backed and fail-closed without calling Self::new.
    assert!(state.pii_vault.is_pg_backed());
    assert!(state.production_fail_closed.load(Ordering::Acquire));

    // Blocker 4: Direct `EntitlementPort::activate_offline_axlic` MUST fail closed 403!
    let valid_env_1 = build_custom_axlic(
        h.ten_id.as_str(),
        1,
        10,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting"],
        None,
    )?;
    let port_err = store
        .activate_offline_axlic(&h.org_1, &valid_env_1.to_string())
        .await
        .err()
        .ok_or_else(|| "direct activate_offline_axlic must be rejected".to_owned())?;
    assert_eq!(port_err.status, 403);
    assert_eq!(port_err.code, "aifina.auth.ai_execution_forbidden");

    // Blocker 1: Submitting a valid signed envelope from ANOTHER account MUST fail 403!
    let other_ten = TenantId::parse("ten_01J00000000000000000000799").map_err(|e| e.to_string())?;
    TenantPodRepo::upsert_tenant_account(
        &h.su,
        &TenantAccountRecord {
            id: other_ten.to_string(),
            owner_identity_id: "usr_01J00000000000000000000799".to_owned(),
            external_flex_account_uuid: None,
            display_name: "Foreign Account".to_owned(),
            tier_plan: "ENTERPRISE".to_owned(),
            holding_affinity_hex: None,
        },
    )
    .await
    .map_err(|e| e.to_string())?;
    let foreign_env = build_signed_axlic(
        other_ten.as_str(),
        1,
        None,
        Some("2028-12"),
        &["app:accounting", "conf:construction"],
        10,
        "999999",
    )?;
    let (st_foreign, _, raw_foreign, j_foreign) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_r2_foreign_acct_001"),
        ],
        Some(json!({ "envelope": foreign_env })),
    )
    .await?;
    assert_eq!(
        st_foreign,
        StatusCode::FORBIDDEN,
        "foreign account envelope must be rejected 403: {raw_foreign}"
    );
    assert_eq!(j_foreign["code"], "aifina.auth.permission_denied");

    // Activate valid seq=1, policy_epoch=10 for h.ten_id.
    let (st_a1, _, raw_a1, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_r2_act_seq1_0000001"),
        ],
        Some(json!({ "envelope": valid_env_1 })),
    )
    .await?;
    assert_eq!(st_a1, StatusCode::OK, "activate seq 1 failed: {raw_a1}");

    // Major 1: Higher seq=2 with LOWER tarifflerPolicyEpoch=9 MUST fail 409!
    let env_2_low_ep = build_custom_axlic(
        h.ten_id.as_str(),
        2,
        9,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting"],
        None,
    )?;
    let (st_ep, _, raw_ep, j_ep) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_r2_low_epoch_000001"),
        ],
        Some(json!({ "envelope": env_2_low_ep })),
    )
    .await?;
    assert_eq!(
        st_ep,
        StatusCode::CONFLICT,
        "lower policy epoch must fail 409: {raw_ep}"
    );
    assert_eq!(j_ep["code"], "axioma.license.stale_policy_epoch");

    // Equal policy epoch=10 at seq=2 succeeds!
    let env_2_ok = build_custom_axlic(
        h.ten_id.as_str(),
        2,
        10,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting"],
        None,
    )?;
    let (st_a2, _, _, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_r2_act_seq2_0000001"),
        ],
        Some(json!({ "envelope": env_2_ok })),
    )
    .await?;
    assert_eq!(st_a2, StatusCode::OK);

    // Blocker 2A: Conflicting payload at seq=2 MUST quarantine BOTH CP and Pod immediately!
    let env_2_conflict = build_custom_axlic(
        h.ten_id.as_str(),
        2,
        10,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting", "conf:construction"],
        None,
    )?;
    let (st_conf, _, _, j_conf) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_r2_conflict_seq2_01"),
        ],
        Some(json!({ "envelope": env_2_conflict })),
    )
    .await?;
    assert_eq!(st_conf, StatusCode::CONFLICT);
    assert_eq!(
        j_conf["code"],
        "aifina.license.envelope_conflict_quarantine"
    );

    // Pod previous grant MUST now be quarantined (commercial write blocked with 402)!
    let memo = json!({
        "description": "Write after CP conflict quarantine",
        "debitAccount": "51",
        "creditAccount": "62",
        "amount": { "minor": "1000", "currency": "RUB" }
    });
    let (st_q_wr, _, raw_q_wr, _) = http_call(
        addr,
        Method::POST,
        "/api/v1/ledger/manual-operations",
        &[
            ("authorization", "Bearer tok_owner"),
            ("idempotency-key", "idem_r2_post_quar_wr_001"),
        ],
        Some(memo),
    )
    .await?;
    assert_eq!(
        st_q_wr,
        StatusCode::PAYMENT_REQUIRED,
        "pod must reject writes after CP conflict quarantine: {raw_q_wr}"
    );

    // Blocker 2B: Advance CP to seq=4 directly (pod lags at seq=2). Submitting seq=3 MUST fail 409
    // and pod MUST stay at seq=2 (never accepting a revision CP already rejected as stale)!
    let keys_json = h
        .pg_config()
        .axlic_verifying_keys_json
        .ok_or("missing keys")?;
    let ring = TrustedKeyRing::from_json_str(&keys_json).map_err(|e| e.to_string())?;
    let validator = compile_axlic_schema_validator(aifina_licensing::AXLIC_SCHEMA_JSON)
        .map_err(|e| e.to_string())?;
    let env_4_cp = build_custom_axlic(
        h.ten_id.as_str(),
        4,
        12,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting"],
        None,
    )?;
    let ver_4 = parse_and_verify_axlic(&env_4_cp.to_string(), &ring, Some(&validator))
        .map_err(|e| e.to_string())?;
    apply_envelope_to_cp(&h.su, &ver_4, PlaneAState::Valid, now_s, now_s)
        .await
        .map_err(|e| e.to_string())?;

    let env_3_stale = build_custom_axlic(
        h.ten_id.as_str(),
        3,
        12,
        Some(&iso_from_epoch(now_s + 86_400 * 60)),
        Some("2027-12"),
        &["app:accounting"],
        None,
    )?;
    let (st_lag, _, raw_lag, j_lag) = http_call(
        addr,
        Method::POST,
        "/api/v1/org/entitlements/activate-axlic",
        &[
            ("authorization", "Bearer tok_admin"),
            ("x-human-actor-proof", "proof_hum_p26"),
            ("idempotency-key", "idem_r2_lag_stale3_00001"),
        ],
        Some(json!({ "envelope": env_3_stale })),
    )
    .await?;
    assert_eq!(
        st_lag,
        StatusCode::CONFLICT,
        "lagging pod must reject CP-stale seq=3: {raw_lag}"
    );
    assert_eq!(j_lag["code"], "aifina.license.stale_envelope_seq");
    let pod_seq: i64 = sqlx::query_scalar(
        "SELECT last_accepted_envelope_seq FROM public.lic_scope_state WHERE account_id = $1 AND instance_id IS NULL",
    )
    .bind(h.ten_id.as_str())
    .fetch_one(&h.su)
    .await
    .map_err(|e| e.to_string())?;
    assert_eq!(pod_seq, 2, "lagging pod must remain at seq=2");
    Ok(())
}
