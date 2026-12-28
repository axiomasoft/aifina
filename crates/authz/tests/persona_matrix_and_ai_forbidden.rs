//! Matrix, latency (`p99 <= 2 us`), 8-persona isolation, `0 TTL` revocation, Boundary-Free
//! Payload Law, 9 `ai_forbidden` locks, and `HumanActorProof` tests (`P2.4 §4.1`).

#![forbid(unsafe_code)]

use std::collections::BTreeSet;
use std::time::Instant;

use aifina_authz::{
    AI_FORBIDDEN_KEYS, AbacContext, AdaptiveSodEngine, BoundaryFreePayloadValidator,
    DecisionEffect, Pdp, PersonaId, PersonaRoleRegistry, PreparedAuthzCommand, RoleAbilityGrant,
    SodGovernanceMode, SubjectSnapshot, UserRoleAssignment, ZeroTtlSnapshotCache,
};
use aifina_core::{ActorId, ActorKind, OrgId, canonicalize_jcs_string};
use serde_json::json;

fn org1() -> OrgId {
    OrgId::parse("org_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

fn actor1() -> ActorId {
    ActorId::parse("usr_01J00000000000000000000001").unwrap_or_else(|_| unreachable!())
}

#[test]
fn persona_matrix_p99_latency_and_boundaries() -> Result<(), String> {
    let ai_count = aifina_authz::ABILITY_CATALOG
        .iter()
        .filter(|a| a.ai_forbidden)
        .count();
    assert_eq!(ai_count, 9);
    assert_eq!(AI_FORBIDDEN_KEYS.len(), 9);

    let org = org1();
    let now = 1_775_000_000i64;
    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    let user = actor1().to_string();

    // No assigned roles -> fail-closed.
    assert!(
        SubjectSnapshot::compile(
            &reg,
            &org,
            &user,
            ActorKind::Human,
            false,
            PersonaId::Owner,
            vec!["*".to_owned()],
            BTreeSet::new(),
            now,
        )
        .is_err()
    );

    // Grant primary_accountant + chief_accountant (in Solo mode so union passes for persona matrix test).
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: "asn_1".to_owned(),
            org_id: org.clone(),
            user_id: user.clone(),
            role_id: "builtin.accountant".to_owned(),
            valid_from_secs: now - 10,
            valid_to_secs: None,
            granted_by: "usr_admin".to_owned(),
            grant_reason: "test".to_owned(),
        },
        |u| {
            AdaptiveSodEngine::check_static_role_union(SodGovernanceMode::SoloFasttrack, u)
                .map(|_| ())
        },
    )
    .map_err(|e| e.to_string())?;

    // Attempt to switch to unassigned persona `owner` -> 403.
    assert!(
        reg.activate_persona(&org, &user, PersonaId::Owner, now)
            .is_err()
    );
    reg.activate_persona(&org, &user, PersonaId::PrimaryAccountant, now)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        reg.last_active_persona(&org, &user, now),
        Some(PersonaId::PrimaryAccountant)
    );

    let snap_pa = SubjectSnapshot::compile(
        &reg,
        &org,
        &user,
        ActorKind::Human,
        false,
        PersonaId::PrimaryAccountant,
        vec!["*".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    assert!(!snap_pa.read_sensitive);

    let pdp = Pdp;
    let rv = reg.rules_version(&org);
    // primary_accountant limit: <= 50_000_000 allowed, > 50_000_000 denied, sensitivity denied.
    assert_eq!(
        pdp.evaluate(
            &snap_pa,
            rv,
            "ledger.entry.post",
            &AbacContext {
                resource_amount_minor: Some(50_000_000),
                ..Default::default()
            }
        )
        .effect,
        DecisionEffect::Allow
    );
    assert_eq!(
        pdp.evaluate(
            &snap_pa,
            rv,
            "ledger.entry.post",
            &AbacContext {
                resource_amount_minor: Some(50_000_001),
                ..Default::default()
            }
        )
        .effect,
        DecisionEffect::Deny
    );
    assert_eq!(
        pdp.evaluate(
            &snap_pa,
            rv,
            "payroll.sensitive.read",
            &AbacContext::default()
        )
        .effect,
        DecisionEffect::Deny
    );

    // Custom role with missing amount limit MUST deny fail-closed unless `'unlimited'`.
    let cloned = reg
        .clone_role(
            "builtin.accountant",
            &org,
            "custom.no_limit",
            "No Limit Test",
        )
        .map_err(|e| e.to_string())?;
    assert_eq!(
        cloned.cloned_from_role_id.as_deref(),
        Some("builtin.accountant")
    );
    reg.update_custom_role_abilities(
        &cloned.id,
        &org,
        vec![RoleAbilityGrant {
            ability_key: "ledger.entry.post".to_owned(),
            condition_axf: None,
        }],
        |_| Ok(()),
    )
    .map_err(|e| e.to_string())?;
    let user_nolim = "usr_01J00000000000000000000002";
    reg.grant_role_to_user(
        UserRoleAssignment {
            id: "asn_2".to_owned(),
            org_id: org.clone(),
            user_id: user_nolim.to_owned(),
            role_id: cloned.id.clone(),
            valid_from_secs: now - 10,
            valid_to_secs: None,
            granted_by: "usr_admin".to_owned(),
            grant_reason: "test".to_owned(),
        },
        |_| Ok(()),
    )
    .map_err(|e| e.to_string())?;
    let snap_nolim = SubjectSnapshot::compile(
        &reg,
        &org,
        user_nolim,
        ActorKind::Human,
        false,
        PersonaId::PrimaryAccountant,
        vec![],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    assert_eq!(
        pdp.evaluate(
            &snap_nolim,
            reg.rules_version(&org),
            "ledger.entry.post",
            &AbacContext {
                resource_amount_minor: Some(100),
                ..Default::default()
            }
        )
        .effect,
        DecisionEffect::Deny
    );

    // Refresh snapshot after role catalog mutations (0 TTL) and measure PDP p99 latency <= 2 us.
    let snap_pa = SubjectSnapshot::compile(
        &reg,
        &org,
        &user,
        ActorKind::Human,
        false,
        PersonaId::PrimaryAccountant,
        vec!["*".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let mut latencies_ns = Vec::with_capacity(10_000);
    let rv_now = reg.rules_version(&org);
    let abac_ok = AbacContext {
        resource_amount_minor: Some(100_000),
        ..Default::default()
    };
    for _ in 0..10_000 {
        let t0 = Instant::now();
        let d = pdp.evaluate(&snap_pa, rv_now, "ledger.entry.post", &abac_ok);
        let elapsed = u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX);
        assert_eq!(d.effect, DecisionEffect::Allow);
        latencies_ns.push(elapsed);
    }
    latencies_ns.sort_unstable();
    let p99_ns = latencies_ns[9_900];
    println!("METRIC pdp_p99_ns={p99_ns}");
    assert!(
        p99_ns <= 2_000,
        "PDP p99 latency {p99_ns}ns exceeded 2000ns SLA"
    );

    // DecisionTrace JCS serialization.
    let d = pdp.evaluate(&snap_pa, rv_now, "ledger.entry.post", &abac_ok);
    let trace_jcs = canonicalize_jcs_string(&d.to_canonical_trace(&snap_pa, "ledger.entry.post"))
        .map_err(|e| e.to_string())?;
    assert!(trace_jcs.contains("\"effect\":\"allow\""));
    Ok(())
}

#[test]
fn auditor_admin_warehouse_and_zero_ttl_revocation() -> Result<(), String> {
    let org = org1();
    let now = 1_775_000_000i64;
    let mut reg = PersonaRoleRegistry::with_seeded_builtins();

    // External auditor requires expiry <= 90 days and 0 write_tier > 0.
    let aud_spec = PersonaId::ExternalAuditor.spec();
    for a in aifina_authz::ABILITY_CATALOG {
        if aud_spec.ability_mask.contains_bit(a.bit_index) {
            assert_eq!(a.write_tier, aifina_authz::WriteTier::Tier0Read);
        }
    }
    let grant_role =
        |reg: &mut PersonaRoleRegistry, id: &str, user: &str, role: &str, exp: Option<i64>| {
            reg.grant_role_to_user(
                UserRoleAssignment {
                    id: id.to_owned(),
                    org_id: org.clone(),
                    user_id: user.to_owned(),
                    role_id: role.to_owned(),
                    valid_from_secs: now - 10,
                    valid_to_secs: exp,
                    granted_by: "usr_adm".to_owned(),
                    grant_reason: "audit".to_owned(),
                },
                |_| Ok(()),
            )
        };

    // Missing valid_to rejected; 91 days rejected; 90 days accepted.
    assert!(grant_role(&mut reg, "aud_bad1", "usr_aud", "builtin.auditor", None).is_err());
    assert!(
        grant_role(
            &mut reg,
            "aud_bad2",
            "usr_aud",
            "builtin.auditor",
            Some(now + 91 * 86_400)
        )
        .is_err()
    );
    grant_role(
        &mut reg,
        "aud_ok",
        "usr_aud",
        "builtin.auditor",
        Some(now - 10 + 90 * 86_400),
    )
    .map_err(|e| e.to_string())?;

    // Admin roles outside accounting/banking/sensitive payroll (SOD-05).
    for adm in [PersonaId::OrgAdmin, PersonaId::InstanceAdmin] {
        let mask = adm.spec().ability_mask;
        for key in [
            "ledger.entry.post",
            "bank.payment.sign_send",
            "bank.draft.push_signed",
            "payroll.sensitive.read",
        ] {
            let bit = aifina_authz::lookup_ability(key)
                .map(|s| s.bit_index)
                .unwrap_or(255);
            assert!(
                !mask.contains_bit(bit),
                "admin `{adm:?}` must NOT hold `{key}`"
            );
        }
    }

    // Immediate 0-TTL revocation against warm cache AND previously prepared command.
    let mut cache = ZeroTtlSnapshotCache::default();
    let user_cfo = "usr_cfo";
    grant_role(&mut reg, "cfo_1", user_cfo, "builtin.cfo", None).map_err(|e| e.to_string())?;

    let warm = cache
        .get_or_refresh(
            &reg,
            &org,
            user_cfo,
            ActorKind::Human,
            false,
            PersonaId::Cfo,
            &[],
            &BTreeSet::new(),
            now,
        )
        .map_err(|e| e.to_string())?
        .clone();
    let prepared = PreparedAuthzCommand {
        ability_key: "treasury.payment_request.approve".to_owned(),
        prepared_rules_version: warm.rules_version,
        abac: AbacContext::default(),
    };
    assert_eq!(
        Pdp.verify_prepared_at_commit(&prepared, &warm, reg.rules_version(&org))
            .effect,
        DecisionEffect::Allow
    );

    // Revoke role -> rules_version bumps atomically; warm cache & prepared cmd immediately denied!
    reg.revoke_user_role(&org, user_cfo, "builtin.cfo");
    assert_eq!(
        Pdp.verify_prepared_at_commit(&prepared, &warm, reg.rules_version(&org))
            .effect,
        DecisionEffect::Deny
    );
    assert!(
        cache
            .get_or_refresh(
                &reg,
                &org,
                user_cfo,
                ActorKind::Human,
                false,
                PersonaId::Cfo,
                &[],
                &BTreeSet::new(),
                now,
            )
            .is_err()
    );

    // Boundary-Free Payload Law (nested array + query).
    assert!(
        BoundaryFreePayloadValidator::validate_json(
            &json!({"items": [{"nested": {"placement_epoch": 2}}]}),
            "",
        )
        .is_err()
    );
    assert!(BoundaryFreePayloadValidator::validate_query(Some("foo=1&company_id=c1")).is_err());
    assert!(BoundaryFreePayloadValidator::is_exempt_route(
        "POST",
        "/api/v1/org/switch"
    ));
    Ok(())
}

#[test]
fn date_decision_ability_catalog_grants_and_zero_ttl_revocation() -> Result<(), String> {
    let org = org1();
    let now = 1_775_000_000i64;
    let spec = aifina_authz::lookup_ability("ledger.period.decide_date")
        .ok_or_else(|| "ledger.period.decide_date must exist in ABILITY_CATALOG".to_owned())?;
    assert_eq!(spec.bit_index, 87);
    assert_eq!(spec.resource_type, "fin_period_close");
    assert_eq!(spec.write_tier, aifina_authz::WriteTier::Tier2Commit);
    assert!(!spec.ai_forbidden);

    let mut reg = PersonaRoleRegistry::with_seeded_builtins();
    let mut seq = 0u32;

    for (user, role, persona, allowed) in [
        ("usr_owner", "builtin.owner", PersonaId::Owner, true),
        ("usr_cfo", "builtin.cfo", PersonaId::Cfo, true),
        (
            "usr_chief",
            "builtin.chief_accountant",
            PersonaId::ChiefAccountant,
            true,
        ),
        (
            "usr_primary",
            "builtin.accountant",
            PersonaId::PrimaryAccountant,
            false,
        ),
        (
            "usr_auditor",
            "builtin.auditor",
            PersonaId::ExternalAuditor,
            false,
        ),
        (
            "usr_org_adm",
            "builtin.org_admin",
            PersonaId::OrgAdmin,
            false,
        ),
        (
            "usr_inst_adm",
            "builtin.instance_admin",
            PersonaId::InstanceAdmin,
            false,
        ),
    ] {
        let valid_to = (persona == PersonaId::ExternalAuditor).then_some(now + 30 * 86_400);
        seq += 1;
        reg.grant_role_to_user(
            UserRoleAssignment {
                id: format!("asn_dd_{seq}"),
                org_id: org.clone(),
                user_id: user.to_owned(),
                role_id: role.to_owned(),
                valid_from_secs: now - 10,
                valid_to_secs: valid_to,
                granted_by: "usr_admin".to_owned(),
                grant_reason: "date_decision_authz_test".to_owned(),
            },
            |_| Ok(()),
        )
        .map(|_| ())
        .map_err(|e| e.to_string())?;
        let snap = SubjectSnapshot::compile(
            &reg,
            &org,
            user,
            ActorKind::Human,
            false,
            persona,
            vec!["*".to_owned()],
            BTreeSet::new(),
            now,
        )
        .map_err(|e| e.to_string())?;
        assert_eq!(
            snap.has_effective_ability("ledger.period.decide_date"),
            allowed,
            "unexpected effective ability for {role}"
        );
        let decision = Pdp.evaluate(
            &snap,
            reg.rules_version(&org),
            "ledger.period.decide_date",
            &AbacContext::default(),
        );
        assert_eq!(
            decision.effect == DecisionEffect::Allow,
            allowed,
            "unexpected PDP decision for {role}"
        );
    }

    // Immediate revocation (0 TTL): revoking chief_accountant bumps rules_version and denies prepared cmd.
    let chief_snap = SubjectSnapshot::compile(
        &reg,
        &org,
        "usr_chief",
        ActorKind::Human,
        false,
        PersonaId::ChiefAccountant,
        vec!["*".to_owned()],
        BTreeSet::new(),
        now,
    )
    .map_err(|e| e.to_string())?;
    let prepared = PreparedAuthzCommand {
        ability_key: "ledger.period.decide_date".to_owned(),
        prepared_rules_version: chief_snap.rules_version,
        abac: AbacContext {
            resource_id: Some("2026-12".to_owned()),
            ..AbacContext::default()
        },
    };
    assert_eq!(
        Pdp.verify_prepared_at_commit(&prepared, &chief_snap, reg.rules_version(&org))
            .effect,
        DecisionEffect::Allow
    );
    reg.revoke_user_role(&org, "usr_chief", "builtin.chief_accountant");
    assert_eq!(
        Pdp.verify_prepared_at_commit(&prepared, &chief_snap, reg.rules_version(&org))
            .effect,
        DecisionEffect::Deny
    );
    Ok(())
}

#[test]
fn org_admin_and_instance_admin_masks_are_strictly_separated() {
    let org_mask = PersonaId::OrgAdmin.spec().ability_mask;
    let inst_mask = PersonaId::InstanceAdmin.spec().ability_mask;

    // Instance admin MUST NOT inherit company-level org_admin abilities.
    for org_only in [
        "org.profile.read",
        "org.profile.update",
        "org.direction.manage",
        "org.migration.execute",
        "authz.role.clone_edit",
        "authz.role.grant",
        "studio.package.read",
        "studio.package.edit_sandbox",
        "studio.package.publish_prod",
        "tax.regcontent.manage",
        "plugin.org.enable",
        "edo.mchd.manage",
        "partner.pool.manage",
        "seams.finbridge.read",
        "seams.finbridge.manage",
    ] {
        let bit = aifina_authz::lookup_ability(org_only)
            .expect("known org_admin ability")
            .bit_index;
        assert!(
            org_mask.contains_bit(bit),
            "org_admin should hold `{org_only}`"
        );
        assert!(
            !inst_mask.contains_bit(bit),
            "instance_admin MUST NOT inherit org_admin ability `{org_only}`"
        );
    }

    // Org admin MUST NOT receive installation-level instance_admin abilities.
    for inst_only in ["lic.envelope.override", "pii.subject.shred"] {
        let bit = aifina_authz::lookup_ability(inst_only)
            .expect("known instance_admin ability")
            .bit_index;
        assert!(
            inst_mask.contains_bit(bit),
            "instance_admin should hold `{inst_only}`"
        );
        assert!(
            !org_mask.contains_bit(bit),
            "org_admin MUST NOT hold instance_admin ability `{inst_only}`"
        );
    }

    // Both retain only shared admin navigation/read abilities, with zero finance rights.
    for shared in [
        "org.session.switch",
        "authz.role.read",
        "authz.persona.switch",
        "lic.envelope.read",
        "plugin.catalog.read",
    ] {
        let bit = aifina_authz::lookup_ability(shared)
            .expect("known shared admin ability")
            .bit_index;
        assert!(org_mask.contains_bit(bit), "org_admin missing `{shared}`");
        assert!(
            inst_mask.contains_bit(bit),
            "instance_admin missing `{shared}`"
        );
    }
    for finance in [
        "ledger.entry.read",
        "ledger.entry.post",
        "bank.statement.read",
        "bank.payment.sign_send",
        "bank.draft.push_signed",
        "payroll.sensitive.read",
        "doc.primary.read",
    ] {
        let bit = aifina_authz::lookup_ability(finance)
            .expect("known finance ability")
            .bit_index;
        assert!(
            !org_mask.contains_bit(bit),
            "org_admin must not hold `{finance}`"
        );
        assert!(
            !inst_mask.contains_bit(bit),
            "instance_admin must not hold `{finance}`"
        );
    }
}
