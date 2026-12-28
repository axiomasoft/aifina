use super::*;

pub(crate) fn register_test_actors(
    state: &ApiState,
    ten_id: &TenantId,
    org_id: &OrgId,
    suffix: &str,
) -> Result<(), String> {
    let admin = ActorId::parse("usr_01J00000000000000000000711").map_err(|e| e.to_string())?;
    let owner = ActorId::parse("usr_01J00000000000000000000712").map_err(|e| e.to_string())?;
    let ai = ActorId::parse("usr_01J00000000000000000000713").map_err(|e| e.to_string())?;
    let s1 = SessionId::parse("ses_01J00000000000000000000711").map_err(|e| e.to_string())?;
    let s2 = SessionId::parse("ses_01J00000000000000000000712").map_err(|e| e.to_string())?;
    let s3 = SessionId::parse("ses_01J00000000000000000000713").map_err(|e| e.to_string())?;

    for (aid, role) in [
        (&admin, "builtin.instance_admin"),
        (&owner, "builtin.chief_accountant"),
        (&ai, "builtin.chief_accountant"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_{}_{role}", aid.as_str()),
                    org_id: org_id.clone(),
                    user_id: aid.as_str().to_owned(),
                    role_id: role.to_owned(),
                    valid_from_secs: 0,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "p26_e2e".to_owned(),
                },
                SodGovernanceMode::ControlledMatrix,
            )
            .map_err(|e| e.to_string())?;
    }

    let tok_admin = format!("tok_admin{suffix}");
    let tok_owner = format!("tok_owner{suffix}");
    let tok_ai = format!("tok_ai{suffix}");
    for (tok, aid, kind, ses, role) in [
        (
            tok_admin.as_str(),
            admin.clone(),
            ActorKind::Human,
            s1.clone(),
            "builtin.instance_admin",
        ),
        (
            tok_owner.as_str(),
            owner,
            ActorKind::Human,
            s2,
            "builtin.chief_accountant",
        ),
        (
            tok_ai.as_str(),
            ai,
            ActorKind::Ai,
            s3,
            "builtin.chief_accountant",
        ),
    ] {
        crate::jwt_harness::on(state).reg(
            tok,
            BearerSession {
                tenant_id: ten_id.clone(),
                org_id: org_id.clone(),
                actor_id: aid,
                actor_kind: kind,
                session_id: ses,
                active_role_id: role.to_owned(),
                policy_epoch: 1,
                staff_epoch: 1,
                visible_direction_ids: "*".to_owned(),
                read_sensitive: true,
            },
        );
    }
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: admin,
        session_id: s1,
        proof_token: "proof_hum_p26".to_owned(),
        issued_at_epoch_seconds: now_utc_secs(),
        max_age_seconds: 3600,
    });
    Ok(())
}

pub(crate) fn build_signed_axlic(
    account_id: &str,
    envelope_seq: i64,
    expires_at: Option<&str>,
    paid_through_period: Option<&str>,
    active_slots: &[&str],
    max_active_orgs: u32,
    monthly_ai_credits_minor: &str,
) -> Result<Value, String> {
    let sk = SigningKey::from_bytes(&TEST_AXLIC_SEED);
    let payload = json!({
        "schema": "axioma.entitlement.envelope.v1",
        "productCode": aifina_licensing::PRODUCT_CODE,
        "envelopeId": format!("env_01J000000000000000000007{:02}", envelope_seq.rem_euclid(90)),
        "envelopeSeq": envelope_seq,
        "accountId": account_id,
        "issuedAt": "2026-01-01T00:00:00Z",
        "planeAInstance": {
            "contour": "smb_team",
            "instanceId": null,
            "leaseMode": if expires_at.is_some() { "annual_subscription" } else { "perpetual" },
            "expiresAt": expires_at,
            "paidThroughPeriod": paid_through_period,
            "graceDays": 14,
            "warnBeforeDays": 14,
            "monotonicClockAnchorEpochSec": 1_700_000_000i64,
            "hwBinding": null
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
            "assignmentRevisionId": format!("trf_rev_01J000000000000000000007{:02}", envelope_seq.rem_euclid(90)),
            "tarifflerPolicyEpoch": envelope_seq.max(1),
            "fundingMode": "direct",
            "activeSlots": active_slots,
            "airgapLocalAiEd25519Pub": null,
            "quotas": {
                "maxActiveOrgs": max_active_orgs,
                "maxConcurrentSeats": 10,
                "maxStorageBytes": "10737418240",
                "monthlyAiCreditsMinor": monthly_ai_credits_minor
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
