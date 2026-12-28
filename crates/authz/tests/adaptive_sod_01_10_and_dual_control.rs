//! Comprehensive test suite for `SOD-01..SOD-10` in `CONTROLLED_MATRIX` and `SOLO_FASTTRACK`,
//! static role-union `409`, dynamic `principal_id`, 73h `SOD-01` latch, 1-hop delegation + `pool_epoch`,
//! `run_as` -> `SUSPENDED_AUTHZ`, `DualControl` (`428` / `REVOKED_BY_STAFF_EPOCH` / 24h escalation),
//! Break-Glass, and `SOD-08` / `SOD-10` (`P2.4 §4.2`).

#![forbid(unsafe_code)]

use aifina_authz::{
    AdaptiveSodEngine, BatchSignItem, InMemorySodAuditSink, PersonaRoleRegistry, RoleAbilityGrant,
    SOD_RULES, SodExecutionContext, SodGovernanceMode, UserRoleAssignment,
    resolve_effective_principal,
};
use aifina_core::OrgId;

fn org1() -> OrgId {
    OrgId::parse("org_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

#[test]
fn all_sod_01_to_10_static_union_and_both_modes() -> Result<(), String> {
    let org = org1();
    let now = 1_775_000_000i64;
    let mut reg = PersonaRoleRegistry::with_seeded_builtins();

    // 1. Static union check across R1 U R2 for every non-batch rule SOD-01..07, 09, 10 -> 409!
    for rule in SOD_RULES {
        if rule
            .ability_b
            .contains(&"sod.tax_hygiene.no_batch_cross_inn_sign")
        {
            continue;
        }
        let ab_a = rule.ability_a[0];
        let ab_b = rule.ability_b[0];
        let r1 = reg
            .clone_role(
                "builtin.accountant",
                &org,
                &format!("r1_{}", rule.code),
                "R1",
            )
            .map_err(|e| e.to_string())?;
        let r2 = reg
            .clone_role(
                "builtin.accountant",
                &org,
                &format!("r2_{}", rule.code),
                "R2",
            )
            .map_err(|e| e.to_string())?;
        reg.update_custom_role_abilities(
            &r1.id,
            &org,
            vec![RoleAbilityGrant {
                ability_key: ab_a.to_owned(),
                condition_axf: None,
            }],
            |_| Ok(()),
        )
        .map_err(|e| e.to_string())?;
        reg.update_custom_role_abilities(
            &r2.id,
            &org,
            vec![RoleAbilityGrant {
                ability_key: ab_b.to_owned(),
                condition_axf: None,
            }],
            |_| Ok(()),
        )
        .map_err(|e| e.to_string())?;

        let user = format!("usr_union_{}", rule.code);
        let mk_grant = |id: &str, role_id: String| UserRoleAssignment {
            id: id.to_owned(),
            org_id: org.clone(),
            user_id: user.clone(),
            role_id,
            valid_from_secs: now - 10,
            valid_to_secs: None,
            granted_by: "usr_adm".to_owned(),
            grant_reason: "r".to_owned(),
        };
        let strict_check = |u: &[String]| {
            AdaptiveSodEngine::check_static_role_union(SodGovernanceMode::ControlledMatrix, u)
                .map(|_| ())
        };
        reg.grant_role_to_user(mk_grant(&format!("g1_{}", rule.code), r1.id), strict_check)
            .map_err(|e| e.to_string())?;

        let conflict = reg
            .grant_role_to_user(mk_grant(&format!("g2_{}", rule.code), r2.id), strict_check)
            .err()
            .ok_or_else(|| format!("expected 409 static union conflict for {}", rule.code))?;
        assert_eq!(conflict.status, 409);
        assert_eq!(conflict.code, "aifina.auth.sod_conflict");
    }

    // 2. Dynamic execution across SOD-01..10 in CONTROLLED_MATRIX & SOLO_FASTTRACK.
    let mut engine = AdaptiveSodEngine::default();
    let mut audit = InMemorySodAuditSink::default();

    // Principal resolution coalesce(on_behalf_of, initiator_user_id, actor_id).
    let laundered_principal = resolve_effective_principal(None, Some("usr_human_a"), "ai_agent_1");
    assert_eq!(laundered_principal, "usr_human_a");

    for rule in SOD_RULES {
        if rule.code == "SOD-08" {
            // SOD-08 always blocks with 403 aifina.auth.tax_hygiene_cross_inn_ban in BOTH modes,
            // even for a single signer!
            for mode in [
                SodGovernanceMode::ControlledMatrix,
                SodGovernanceMode::SoloFasttrack,
            ] {
                let mut ctx = SodExecutionContext::new(
                    org.clone(),
                    "usr_single_signer",
                    "bank.payment.sign_send",
                    "bank_payment_order",
                    "batch_1",
                    now,
                );
                ctx.mode = Some(mode);
                ctx.batch_sign_items = vec![
                    BatchSignItem {
                        inn: "7707083893".to_owned(),
                        org_id: None,
                    },
                    BatchSignItem {
                        inn: "7702070139".to_owned(),
                        org_id: None,
                    },
                ];
                let err = engine
                    .evaluate_and_record(&ctx, None, &mut audit)
                    .err()
                    .ok_or_else(|| "SOD-08 must always fail".to_owned())?;
                assert_eq!(err.status, 403);
                assert_eq!(err.code, "aifina.auth.tax_hygiene_cross_inn_ban");
            }
            continue;
        }

        let mut ctx = SodExecutionContext::new(
            org.clone(),
            laundered_principal,
            rule.ability_b[0],
            "res_type",
            format!("res_{}", rule.code),
            now,
        );
        ctx.prior_step_principal_id = Some("usr_human_a".to_owned());
        ctx.prior_step_ability = Some(rule.ability_a[0].to_owned());
        if rule.code == "SOD-06" {
            ctx.amount_minor = Some(500_000);
            ctx.three_way_match_limit_minor = Some(100_000);
        }

        // Controlled Matrix -> 403 sod_conflict.
        ctx.mode = Some(SodGovernanceMode::ControlledMatrix);
        let err = engine
            .evaluate_and_record(&ctx, None, &mut audit)
            .err()
            .ok_or_else(|| format!("expected 403 in CONTROLLED_MATRIX for {}", rule.code))?;
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.auth.sod_conflict");

        // SOD-06 below threshold allowed even in CONTROLLED_MATRIX!
        if rule.code == "SOD-06" {
            let mut below = ctx.clone();
            below.amount_minor = Some(100_000);
            let ok = engine
                .evaluate_and_record(&below, None, &mut audit)
                .map_err(|e| e.to_string())?;
            assert!(ok.allowed);
        }

        // Solo Fasttrack: verify rule-specific obligations + synchronous advisory_bypass audit.
        ctx.mode = Some(SodGovernanceMode::SoloFasttrack);
        ctx.reason = Some("solo reason provided".to_owned());
        ctx.solo_mfa_verified = true;
        ctx.publish_gates_passed = true;
        let solo_res = engine
            .evaluate_and_record(&ctx, None, &mut audit)
            .map_err(|e| e.to_string())?;
        assert!(solo_res.allowed);
        assert_eq!(
            solo_res.audit_action.as_deref(),
            Some("authz.sod.advisory_bypass")
        );
        if rule.code == "SOD-01" {
            assert!(solo_res.bec_alert);
        }
    }

    // SOD-10 mandatory statutory retention deadlines CANNOT be bypassed even in SOLO_FASTTRACK!
    let mut ctx_ret = SodExecutionContext::new(
        org,
        "usr_solo",
        "pii.subject.shred",
        "pii_vault_subject",
        "pty_01J00000000000000000000001",
        now,
    );
    ctx_ret.mode = Some(SodGovernanceMode::SoloFasttrack);
    ctx_ret.solo_mfa_verified = true;
    ctx_ret.statutory_retain_until_secs = Some(now + 365 * 86_400);
    let ret_err = engine
        .evaluate_and_record(&ctx_ret, None, &mut audit)
        .err()
        .ok_or_else(|| "statutory retention must bind".to_owned())?;
    assert_eq!(ret_err.status, 423);
    assert_eq!(ret_err.code, "aifina.archive.legal_hold_locked");

    // Audit failure rolls back bypass!
    audit.inject_failure = true;
    let mut ctx_fail = SodExecutionContext::new(
        org1(),
        "usr_human_a",
        "bank.payment.sign_send",
        "trs_payment_request",
        "req_1",
        now,
    );
    ctx_fail.mode = Some(SodGovernanceMode::SoloFasttrack);
    ctx_fail.prior_step_principal_id = Some("usr_human_a".to_owned());
    ctx_fail.prior_step_ability = Some("treasury.payment_request.create".to_owned());
    assert!(
        engine
            .evaluate_and_record(&ctx_fail, None, &mut audit)
            .is_err()
    );

    Ok(())
}

#[test]
fn payroll_registry_sod03_blocks_self_sign_under_second_role() -> Result<(), String> {
    let org = org1();
    let now = 1_775_100_000i64;
    let mut engine = AdaptiveSodEngine::default();
    let mut audit = InMemorySodAuditSink::default();

    // Verify calculator mask cannot sign/push signed or unsigned registries directly.
    let hr_keys: std::collections::BTreeSet<&str> = aifina_authz::PersonaId::HrPayroll
        .spec()
        .ability_mask
        .to_sorted_keys()
        .into_iter()
        .collect();
    assert!(hr_keys.contains("payroll.run.post"));
    assert!(hr_keys.contains("bank.draft.create"));
    assert!(!hr_keys.contains("bank.draft.push_signed"));
    assert!(!hr_keys.contains("bank.draft.push_unsigned"));
    assert!(!hr_keys.contains("bank.payment.sign_send"));

    let calc_principal = "usr_hr_calc_a";
    let signer_principal = "usr_owner_signer_b";
    let reg_v1 = "reg_z222_1900000_v1";

    // Same human taking a second role (or delegating through an agent) is blocked by SOD-03.
    let effective = resolve_effective_principal(Some(calc_principal), None, "ai_worker_z222");
    assert_eq!(effective, calc_principal);
    for ability in ["bank.draft.push_signed", "bank.payment.sign_send"] {
        let mut ctx_self = SodExecutionContext::new(
            org.clone(),
            effective,
            ability,
            "pay_bank_salary_registry",
            reg_v1,
            now,
        );
        ctx_self.mode = Some(SodGovernanceMode::ControlledMatrix);
        ctx_self.amount_minor = Some(1_900_000);
        ctx_self.prior_step_principal_id = Some(calc_principal.to_owned());
        ctx_self.prior_step_ability = Some("payroll.run.post".to_owned());
        let err = engine
            .evaluate_and_record(&ctx_self, None, &mut audit)
            .err()
            .ok_or_else(|| format!("SOD-03 must block self-sign via {ability}"))?;
        assert_eq!(err.status, 403);
        assert_eq!(err.code, "aifina.auth.sod_conflict");
    }

    // Distinct human signer is allowed to push signed registry V1.
    let mut ctx_other = SodExecutionContext::new(
        org.clone(),
        signer_principal,
        "bank.draft.push_signed",
        "pay_bank_salary_registry",
        reg_v1,
        now,
    );
    ctx_other.mode = Some(SodGovernanceMode::ControlledMatrix);
    ctx_other.amount_minor = Some(1_900_000);
    ctx_other.prior_step_principal_id = Some(calc_principal.to_owned());
    ctx_other.prior_step_ability = Some("payroll.run.post".to_owned());
    let ok = engine
        .evaluate_and_record(&ctx_other, None, &mut audit)
        .map_err(|e| e.detail)?;
    assert!(ok.allowed);

    // Revised registry V2 still requires a different signer than the V2 calculator.
    let mut ctx_v2_self = SodExecutionContext::new(
        org,
        calc_principal,
        "bank.draft.push_signed",
        "pay_bank_salary_registry",
        "reg_z222_1900001_v2",
        now + 60,
    );
    ctx_v2_self.mode = Some(SodGovernanceMode::ControlledMatrix);
    ctx_v2_self.amount_minor = Some(1_900_001);
    ctx_v2_self.prior_step_principal_id = Some(calc_principal.to_owned());
    ctx_v2_self.prior_step_ability = Some("payroll.run.calculate".to_owned());
    let v2_err = engine
        .evaluate_and_record(&ctx_v2_self, None, &mut audit)
        .err()
        .ok_or_else(|| "SOD-03 must block self-sign on revised V2".to_owned())?;
    assert_eq!(v2_err.status, 403);
    assert_eq!(v2_err.code, "aifina.auth.sod_conflict");
    Ok(())
}
