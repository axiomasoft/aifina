use super::*;

fn id(prefix: &str) -> Result<PrefixedUlid, PinResolutionError> {
    PrefixedUlid::generate(prefix).map_err(|e| PinResolutionError::InvalidPin(e.to_string()))
}

fn d(raw: &str) -> Result<BusinessDate, PinResolutionError> {
    BusinessDate::parse(raw).map_err(|e| PinResolutionError::InvalidPin(e.to_string()))
}

#[test]
fn closed_period_defaults_to_strict_replay_and_requires_audit_for_patch()
-> Result<(), PinResolutionError> {
    let tenant = TenantId::generate();
    let org = OrgId::generate();
    let orig_id = id("pin")?;
    let patch_id = id("pin")?;

    let orig = PackPinRecord {
        id: orig_id.clone(),
        tenant_id: tenant.clone(),
        org_id: org.clone(),
        jurisdiction_code: "XX".to_owned(),
        pack_family: "tax-accounting".to_owned(),
        pack_id: "xx.tax".to_owned(),
        pack_semver: "2026.1.0".to_owned(),
        pinned_pack_sha256: "1".repeat(64),
        calc_wasm_sha256: Some("2".repeat(64)),
        rule_trace_sha256: None,
        retroactive_amendment_of: None,
        replay_policy: ReplayPolicy::StrictHistoricalReplay,
        valid_from: d("2026-01-01")?,
        valid_to: Some(d("2027-01-01")?),
        recorded_at_ms: 1_000,
        superseded_by_id: Some(patch_id.clone()),
        superseded_at_ms: Some(2_000),
    };
    let patch = PackPinRecord {
        id: patch_id.clone(),
        tenant_id: tenant.clone(),
        org_id: org.clone(),
        jurisdiction_code: "XX".to_owned(),
        pack_family: "tax-accounting".to_owned(),
        pack_id: "xx.tax".to_owned(),
        pack_semver: "2026.2.0".to_owned(),
        pinned_pack_sha256: "3".repeat(64),
        calc_wasm_sha256: Some("4".repeat(64)),
        rule_trace_sha256: None,
        retroactive_amendment_of: Some(orig_id.clone()),
        replay_policy: ReplayPolicy::ApplyRetroactivePatch,
        valid_from: d("2026-01-01")?,
        valid_to: Some(d("2027-01-01")?),
        recorded_at_ms: 2_000,
        superseded_by_id: None,
        superseded_at_ms: None,
    };
    let pins = vec![orig, patch];

    let strict = PackPinResolver::resolve(
        &pins,
        &PinResolutionRequest {
            tenant_id: tenant.clone(),
            jurisdiction_code: "XX".to_owned(),
            pack_family: Some("tax-accounting".to_owned()),
            valid_date: d("2026-08-18")?,
            period_status: PeriodPinStatus::Closed,
            requested_policy: None,
            retroactive_audit: None,
        },
    )?;
    assert_eq!(strict.pin.id, orig_id);
    assert_eq!(
        strict.effective_policy,
        ReplayPolicy::StrictHistoricalReplay
    );
    assert_eq!(strict.available_retroactive_patch, Some(patch_id.clone()));

    let no_audit = PackPinResolver::resolve(
        &pins,
        &PinResolutionRequest {
            tenant_id: tenant.clone(),
            jurisdiction_code: "XX".to_owned(),
            pack_family: None,
            valid_date: d("2026-08-18")?,
            period_status: PeriodPinStatus::Closed,
            requested_policy: Some(ReplayPolicy::ApplyRetroactivePatch),
            retroactive_audit: None,
        },
    );
    assert!(matches!(
        no_audit,
        Err(PinResolutionError::RetroactiveAuditRequired(_))
    ));

    let patched = PackPinResolver::resolve(
        &pins,
        &PinResolutionRequest {
            tenant_id: tenant.clone(),
            jurisdiction_code: "XX".to_owned(),
            pack_family: None,
            valid_date: d("2026-08-18")?,
            period_status: PeriodPinStatus::Closed,
            requested_policy: Some(ReplayPolicy::ApplyRetroactivePatch),
            retroactive_audit: Some(RetroactivePatchAudit {
                actor_id: ActorId::generate(),
                reason: "Statutory retroactive rate revision".to_owned(),
                legal_basis: "ACT-2026-42".to_owned(),
                target_patch_pin_id: patch_id.clone(),
                approved_at_ms: 3_000,
            }),
        },
    )?;
    assert_eq!(patched.pin.id, patch_id);
    assert!(patched.retroactive_audit_sha256.is_some());

    let stamp = PackPinResolver::build_stamp(&patched, "9".repeat(64))?;
    let mut filing = StampedRegulatoryArtifact::new(id("tax")?, "FILING");
    filing.stamp_immutable(stamp.clone())?;
    filing.stamp_immutable(stamp)?;
    let conflict = filing.stamp_immutable(PackPinResolver::build_stamp(&strict, "8".repeat(64))?);
    assert!(matches!(
        conflict,
        Err(PinResolutionError::ImmutableStampConflict { .. })
    ));
    Ok(())
}
