use super::*;

pub(super) async fn boot(fixture: &VaultFixture) -> Result<Arc<ApiState>, String> {
    let ten_id = fixture.ten_id.clone();
    let org_id = fixture.org_id.clone();
    let acct_actor = fixture.acct_actor.clone();
    let admin_actor = fixture.admin_actor.clone();
    let acct_ses = fixture.acct_ses.clone();
    let admin_ses = fixture.admin_ses.clone();
    let now_secs = fixture.now_secs;
    let lic_seed = *b"axioma-lic-ed25519-2026-q4-test1";
    let state = Arc::new(
        ApiState::new_production_pg(
            ApiConfig::default(),
            fixture.pg_cfg.clone(),
            CancellationToken::new(),
        )
        .await
        .map_err(|p| format!("new_production_pg failed: {}", p.detail))?,
    );
    // Disable P2.3 authority boot fence for HTTP tests until we explicitly test Blocker 6 below.
    state.enable_authority_enforcement(false);
    if let Some(ref es) = state.entitlement_store {
        use base64::Engine as _;
        use ed25519_dalek::Signer as _;
        let sk = ed25519_dalek::SigningKey::from_bytes(&lic_seed);
        let payload = serde_json::json!({
            "schema": "axioma.entitlement.envelope.v1",
            "productCode": aifina_licensing::PRODUCT_CODE,
            "envelopeId": "env_01J00000000000000000000099",
            "envelopeSeq": 1,
            "accountId": ten_id.as_str(),
            "issuedAt": "2026-01-01T00:00:00Z",
            "planeAInstance": {
                "contour": "smb_team", "instanceId": null, "leaseMode": "perpetual",
                "expiresAt": null, "paidThroughPeriod": "2029-12", "graceDays": 14,
                "warnBeforeDays": 14, "monotonicClockAnchorEpochSec": 1_700_000_000i64, "hwBinding": null
            },
            "planeBRegcontent": {
                "channels": ["stable"], "updatesUntil": "2029-12-31T23:59:59Z",
                "lawWatchDeltasEnabled": true, "tksSubmissionProvider": "astral_oem_primary",
                "tksSubmissionOrgsQuota": 10, "stalePackReadWriteAllowed": true
            },
            "planeCTariffler": {
                "assignmentRevisionId": "trf_rev_01J00000000000000000000099",
                "tarifflerPolicyEpoch": 1, "fundingMode": "direct",
                "activeSlots": ["app:accounting", "addon:ai_autopilot"],
                "airgapLocalAiEd25519Pub": null,
                "quotas": { "maxActiveOrgs": 10, "maxConcurrentSeats": 10, "maxStorageBytes": "10737418240", "monthlyAiCreditsMinor": "500000" }
            }
        });
        let p_bytes = aifina_core::canonicalize_jcs_bytes(&payload).map_err(|e| e.to_string())?;
        let sig = base64::engine::general_purpose::STANDARD.encode(sk.sign(&p_bytes).to_bytes());
        let raw_axlic = serde_json::json!({
            "envelopeVersion": 1,
            "keyId": "axioma-lic-ed25519-2026-q4",
            "payload": payload,
            "signatureEd25519": sig
        })
        .to_string();
        let boot_ctx = aifina_core::TenantCtx {
            tenant_id: ten_id.clone(),
            org_id: org_id.clone(),
            actor_id: admin_actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: admin_ses.clone(),
            active_role_id: "builtin.instance_admin".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            correlation_id: aifina_core::CommandReceiptId::generate(),
            visible_direction_ids: "*".to_owned(),
            read_sensitive: false,
            operational_unit_id: None,
            scope_attrs: Default::default(),
        };
        es.activate_axlic_for_ctx(&boot_ctx, &raw_axlic, now_secs)
            .await
            .map_err(|e| format!("activate_axlic_for_ctx failed: {}", e.detail))?;
    }
    assert!(
        state.pii_vault.is_pg_backed(),
        "Blocker 1: new_production_pg MUST wire PostgreSQL PII Vault store"
    );
    assert_eq!(
        state.pii_vault.registered_signer_count(),
        1,
        "Blocker 7: new_production_pg MUST load responsible signers from production config"
    );
    for (aid, role) in [
        (acct_actor.as_str(), "builtin.chief_accountant"),
        (admin_actor.as_str(), "builtin.instance_admin"),
    ] {
        state
            .authz
            .grant_role(
                UserRoleAssignment {
                    id: format!("asn_pg_{aid}_{role}"),
                    org_id: org_id.clone(),
                    user_id: aid.to_owned(),
                    role_id: role.to_owned(),
                    valid_from_secs: now_secs - 10,
                    valid_to_secs: None,
                    granted_by: "usr_root".to_owned(),
                    grant_reason: "p25_pg19_e2e".to_owned(),
                },
                SodGovernanceMode::ControlledMatrix,
            )
            .map_err(|e| e.to_string())?;
    }
    crate::jwt_harness::on(&state).reg(
        "tok_pg_acct",
        BearerSession {
            tenant_id: ten_id.clone(),
            org_id: org_id.clone(),
            actor_id: acct_actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: acct_ses.clone(),
            active_role_id: "chief_accountant".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );
    crate::jwt_harness::on(&state).reg(
        "tok_pg_admin",
        BearerSession {
            tenant_id: ten_id,
            org_id,
            actor_id: admin_actor.clone(),
            actor_kind: ActorKind::Human,
            session_id: admin_ses.clone(),
            active_role_id: "instance_admin".to_owned(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: "*".to_owned(),
            read_sensitive: true,
        },
    );
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: acct_actor,
        session_id: acct_ses,
        proof_token: "mfa_pg_acct".to_owned(),
        issued_at_epoch_seconds: now_secs,
        max_age_seconds: 300,
    });
    state.register_human_actor_proof(HumanActorProof {
        actor_user_id: admin_actor,
        session_id: admin_ses,
        proof_token: "mfa_pg_admin".to_owned(),
        issued_at_epoch_seconds: now_secs,
        max_age_seconds: 300,
    });
    Ok(state)
}
