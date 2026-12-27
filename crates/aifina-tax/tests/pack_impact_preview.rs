//! Read-only pack impact preview, interval boundary preservation, and entitlement separation tests.

use std::collections::{BTreeMap, BTreeSet};
use std::future::{Future, ready};

use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, OrgId, PrefixedUlid, ProblemDetails,
    RationalRate, RoundingMode, SessionId, TaxId, TenantCtx, TenantId, apply_rational_rate,
};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
use aifina_tax::adapters::dispatch::{authorize, authorize_preview, command_ability, query};
use aifina_tax::adapters::pack_impact::preview_pack_impact;
use aifina_tax::domain::pack_impact::{
    ApplicabilityVerdict, PackImpactRequest, RuleIntervalSpec, UpdateEntitlement, split_interval,
};
use aifina_tax::domain::pack_pinning::{
    PackPinRecord, PackPinResolver, PeriodPinStatus, PinResolutionError, PinResolutionRequest,
    ReplayPolicy, RetroactivePatchAudit,
};
use aifina_tax::domain::return_inputs::{AppliedRuleRef, select_effective_rule};
use aifina_tax::ports::{Param, TaxStorePort};
use semver::Version;

type Row = BTreeMap<String, String>;

fn block_on<T, F: Future<Output = Result<T, Box<dyn std::error::Error>>>>(
    fut: F,
) -> Result<T, Box<dyn std::error::Error>> {
    let mut fut = std::pin::pin!(fut);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(val) => val,
        std::task::Poll::Pending => Err("unexpected pending future in sync test double".into()),
    }
}

#[derive(Default)]
struct ReadOnlyFakeStore {
    active_pack: Vec<Row>,
    parent_pack: Vec<Row>,
    subscriptions: Vec<Row>,
    rules: Vec<Row>,
    snapshots: Vec<Row>,
    execute_calls: usize,
    lock_calls: usize,
    query_calls: usize,
}

impl DualDbSqlTx for ReadOnlyFakeStore {
    fn lock_entity(
        &mut self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        self.lock_calls += 1;
        ready(Ok(()))
    }

    fn query_rows(
        &mut self,
        _: &str,
        _: Vec<SqlParam>,
    ) -> impl Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        ready(Ok(Vec::new()))
    }

    fn execute(
        &mut self,
        _: &str,
        _: Vec<Param>,
    ) -> impl Future<Output = Result<u64, ProblemDetails>> + Send {
        self.execute_calls += 1;
        ready(Err(ProblemDetails::from_code(
            "aifina.tax.unexpected_write",
            "preview must never mutate storage",
        )
        .with_status(500)))
    }

    fn verify_org(
        &mut self,
        _: &TenantCtx,
    ) -> impl Future<Output = Result<(), ProblemDetails>> + Send {
        ready(Ok(()))
    }
}

impl TaxStorePort for ReadOnlyFakeStore {
    const PERIOD_INPUTS: &'static str = "";

    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl Future<Output = Result<Vec<Row>, ProblemDetails>> + Send {
        self.query_calls += 1;
        let out = if sql.contains("FROM lic_scope_state") {
            self.subscriptions.clone()
        } else if sql.contains("FROM tax_pack_install") {
            let wanted = match args.get(1) {
                Some(Param::Text(s)) => s.as_str(),
                _ => "",
            };
            self.active_pack
                .iter()
                .chain(self.parent_pack.iter())
                .filter(|r| r.get("pack_code").map(String::as_str) == Some(wanted))
                .cloned()
                .collect()
        } else if sql.contains("FROM tax_rule") {
            self.rules.clone()
        } else if sql.contains("FROM tax_return_snapshot") {
            self.snapshots.clone()
        } else {
            Vec::new()
        };
        ready(Ok(out))
    }

    fn module(
        &mut self,
        _: &str,
        _: &str,
    ) -> impl Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
        ready(Ok(Vec::new()))
    }
}

fn ctx(role: &str) -> TenantCtx {
    TenantCtx {
        org_id: OrgId::from_parts(1, 0, 10),
        actor_id: ActorId::from_parts(1, 0, 11),
        actor_kind: ActorKind::Human,
        tenant_id: TenantId::from_parts(1, 0, 12),
        session_id: SessionId::from_parts(1, 0, 13),
        active_role_id: role.to_owned(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::from_parts(1, 0, 14),
        visible_direction_ids: "*".into(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn sha(ch: char) -> String {
    std::iter::repeat_n(ch, 64).collect()
}

fn sub_row(updates_until: &str, channels: &[&str]) -> Row {
    let envelope = serde_json::json!({
        "payload": {
            "planeBRegcontent": {
                "updatesUntil": updates_until,
                "channels": channels
            }
        }
    });
    BTreeMap::from([("signed_envelope_jcs".into(), envelope.to_string())])
}

fn parent_row(code: &str, ver: &str, digest: &str, jur: &str, slots: &[&str]) -> Row {
    let manifest = serde_json::json!({
        "packId": code,
        "version": ver,
        "minSdkVersion": "0.1.0",
        "jurisdiction": jur,
        "channel": "stable",
        "packKind": "federal_base",
        "extensionSlots": slots,
        "populatedSlots": []
    });
    BTreeMap::from([
        ("id".into(), TaxId::from_parts(1, 0, 100).to_string()),
        ("pack_code".into(), code.into()),
        ("semver".into(), ver.into()),
        ("content_sha256".into(), digest.into()),
        ("manifest_jcs".into(), manifest.to_string()),
    ])
}

fn base_req(
    pack_code: &str,
    ver: &str,
    jur: &str,
    channel: &str,
) -> Result<PackImpactRequest, Box<dyn std::error::Error>> {
    Ok(PackImpactRequest {
        pack_code: pack_code.into(),
        semver: Version::parse(ver)?,
        min_sdk_version: Version::parse("0.1.0")?,
        jurisdiction: jur.into(),
        channel: channel.into(),
        pack_kind: "federal_base".into(),
        content_sha256: sha('b'),
        parent_base_pack_id: None,
        parent_base_version_range: None,
        populated_slots: BTreeSet::new(),
        wasm_module_sha256: None,
        rules: vec![],
        as_of_ms: 1_799_193_600_000, // 2027-01-06T00:00:00Z
        expected_parent_sha256: None,
        reconciliation_key: Some("recon-j16a-key".into()),
    })
}

fn d(y: i16, m: i8, day: i8) -> Result<BusinessDate, Box<dyn std::error::Error>> {
    Ok(BusinessDate::new(y, m, day)?)
}

#[test]
fn preview_preserves_both_boundaries_without_writes_and_separates_r2_r3()
-> Result<(), Box<dyn std::error::Error>> {
    block_on(async {
        let ctx = ctx("chief_accountant");
        let snap_r2 = TaxId::from_parts(1, 0, 202).to_string();
        let unit = TaxId::from_parts(1, 0, 201).to_string();
        let rule_r1_id = TaxId::from_parts(1, 0, 301).to_string();

        let mut store = ReadOnlyFakeStore {
            active_pack: vec![parent_row("base-xx", "1.0.0", &sha('a'), "XX", &["slot_a"])],
            parent_pack: vec![parent_row("base-xx", "1.0.0", &sha('a'), "XX", &["slot_a"])],
            subscriptions: vec![sub_row("2027-12-31T00:00:00Z", &["stable"])],
            rules: vec![BTreeMap::from([
                ("id".into(), rule_r1_id.clone()),
                ("valid_from".into(), "2026-12-01".into()),
                ("valid_to".into(), "2027-01-01".into()),
            ])],
            snapshots: vec![BTreeMap::from([
                ("id".into(), snap_r2.clone()),
                ("filing_unit_id".into(), unit),
                ("reporting_period".into(), "2026-12".into()),
                ("form_code".into(), "monthly".into()),
                ("status".into(), "FILED_LOCKED".into()),
                ("pack_sha256".into(), sha('a')),
                ("rule_snapshot_hash".into(), sha('c')),
                ("cutoff".into(), "1799020800000".into()), // 2027-01-04T00:00:00Z
                ("lock_status".into(), "FILED_LOCKED".into()),
            ])],
            ..Default::default()
        };

        let mut req = base_req("base-xx", "1.1.0", "XX", "stable")?;
        req.rules = vec![RuleIntervalSpec {
            rule_code: "sales".into(),
            valid_from: d(2026, 12, 29)?,
            valid_to: Some(d(2026, 12, 31)?),
        }];
        req.expected_parent_sha256 = Some(sha('a'));
        req.parent_base_pack_id = Some("base-xx".into());

        let preview = preview_pack_impact(&mut store, &ctx, &req).await?;
        assert!(!preview.mutates_data);
        assert!(!preview.extends_license);
        assert!(!preview.confirms_filing);
        assert_eq!(store.execute_calls, 0);
        assert_eq!(store.lock_calls, 0);
        assert_eq!(preview.applicability, ApplicabilityVerdict::Applicable);
        assert!(preview.update_entitlement.is_entitled());
        assert!(preview.can_install_new);
        assert!(!preview.parent_changed_since_expected);
        assert_eq!(preview.reconciliation_key, "recon-j16a-key");
        assert_eq!(preview.rule_impacts.len(), 1);

        let split = preview.rule_impacts[0].split;
        let left = split.retained_before.ok_or("missing retained_before")?;
        let right = split.retained_after.ok_or("missing retained_after")?;
        assert_eq!(left.valid_from, d(2026, 12, 1)?);
        assert_eq!(left.valid_to, Some(d(2026, 12, 29)?));
        assert_eq!(split.replaced.valid_from, d(2026, 12, 29)?);
        assert_eq!(split.replaced.valid_to, Some(d(2026, 12, 31)?));
        assert_eq!(right.valid_from, d(2026, 12, 31)?);
        assert_eq!(right.valid_to, Some(d(2027, 1, 1)?));
        assert_eq!(preview.affected_documents.len(), 1);
        assert_eq!(preview.affected_documents[0].snapshot_id, snap_r2);
        assert!(preview.affected_documents[0].filed_locked);

        // Knowledge-time comparison (Jan 4 vs Jan 6) + exact rational R3 math (90000 + 15500 = 105500).
        let rules = vec![
            AppliedRuleRef {
                rule_code: "sales".into(),
                rate_num: 1,
                rate_den: 10,
                rounding_mode: RoundingMode::HalfUp,
                valid_from: d(2026, 12, 1)?,
                valid_to: Some(d(2027, 1, 1)?),
                registered_at_date: d(2026, 12, 1)?,
            },
            AppliedRuleRef {
                rule_code: "sales".into(),
                rate_num: 1,
                rate_den: 8,
                rounding_mode: RoundingMode::HalfUp,
                valid_from: d(2026, 12, 29)?,
                valid_to: Some(d(2026, 12, 31)?),
                registered_at_date: d(2027, 1, 5)?,
            },
        ];
        let rate_on = |op: BusinessDate, know: BusinessDate| {
            let r = select_effective_rule(&rules, "sales", op, know).ok_or("missing rule")?;
            Ok::<_, Box<dyn std::error::Error>>((r.rate_num, r.rate_den))
        };
        assert_eq!(rate_on(d(2026, 12, 29)?, d(2027, 1, 4)?)?, (1, 10));
        assert_eq!(rate_on(d(2026, 12, 28)?, d(2027, 1, 6)?)?, (1, 10));
        assert_eq!(rate_on(d(2026, 12, 29)?, d(2027, 1, 6)?)?, (1, 8));
        assert_eq!(rate_on(d(2026, 12, 30)?, d(2027, 1, 6)?)?, (1, 8));
        assert_eq!(rate_on(d(2026, 12, 31)?, d(2027, 1, 6)?)?, (1, 10));

        let r1_tax = apply_rational_rate(900_000, RationalRate::new(1, 10)?, RoundingMode::HalfUp)?;
        let r2_late = apply_rational_rate(124_000, RationalRate::new(1, 8)?, RoundingMode::HalfUp)?;
        let r2_total =
            apply_rational_rate(1_024_000, RationalRate::new(1, 10)?, RoundingMode::HalfUp)?;
        let r3_total = r1_tax + r2_late;
        assert_eq!(r1_tax, 90_000);
        assert_eq!(r2_total, 102_400);
        assert_eq!(r2_late, 15_500);
        assert_eq!(r3_total, 105_500);
        assert_eq!(r3_total - r2_total, 3_100);

        // Repeat preview after parent digest changes.
        store.active_pack = vec![parent_row("base-xx", "1.0.1", &sha('d'), "XX", &["slot_a"])];
        store.parent_pack = vec![parent_row("base-xx", "1.0.1", &sha('d'), "XX", &["slot_a"])];
        let repeat = preview_pack_impact(&mut store, &ctx, &req).await?;
        assert!(repeat.parent_changed_since_expected);
        assert_eq!(
            repeat.parent.ok_or("missing parent")?.content_sha256,
            sha('d')
        );
        assert_eq!(repeat.reconciliation_key, "recon-j16a-key");
        assert_eq!(store.execute_calls, 0);

        // Non-overlapping interval returns None.
        assert!(
            split_interval(
                d(2026, 12, 1)?,
                Some(d(2026, 12, 29)?),
                d(2026, 12, 29)?,
                Some(d(2026, 12, 31)?)
            )
            .is_none()
        );

        // Dispatch query path also performs zero writes.
        let json_req = serde_json::to_string(&req)?;
        let out = query(
            &mut store,
            &ctx,
            "tax.preview_pack_impact",
            &json_req,
            req.as_of_ms,
        )
        .await?;
        assert!(out.contains("\"mutatesData\":false"));
        assert_eq!(store.execute_calls, 0);

        // Both chief_accountant and org_admin may preview impact.
        authorize_preview(&ctx, false)?;
        authorize_preview(&self::ctx("org_admin"), false)?;

        Ok(())
    })
}

#[test]
fn separates_entitlement_scope_parent_and_explicit_retroactive_override()
-> Result<(), Box<dyn std::error::Error>> {
    block_on(async {
        let reader = ctx("chief_accountant");

        // 1. Expired subscription blocks new install even when pack is applicable.
        let mut store = ReadOnlyFakeStore {
            active_pack: vec![parent_row("base-xx", "1.0.0", &sha('a'), "XX", &["slot_a"])],
            parent_pack: vec![parent_row("base-xx", "1.0.0", &sha('a'), "XX", &["slot_a"])],
            subscriptions: vec![sub_row("2027-01-01T00:00:00Z", &["stable"])],
            ..Default::default()
        };
        let req = base_req("base-xx", "1.1.0", "XX", "stable")?;
        let exp = preview_pack_impact(&mut store, &reader, &req).await?;
        assert_eq!(exp.applicability, ApplicabilityVerdict::Applicable);
        assert!(matches!(
            exp.update_entitlement,
            UpdateEntitlement::Expired { .. }
        ));
        assert_eq!(
            exp.update_entitlement
                .refusal_problem()
                .ok_or("problem")?
                .code,
            "aifina.tax.subscription_expired"
        );
        assert!(!exp.can_install_new);
        assert!(!exp.extends_license);
        assert!(!exp.confirms_filing);

        // 2. Wrong channel is distinct from expired and missing.
        store.subscriptions = vec![sub_row("2027-12-31T00:00:00Z", &["beta"])];
        let ch = preview_pack_impact(&mut store, &reader, &req).await?;
        assert!(matches!(
            ch.update_entitlement,
            UpdateEntitlement::ChannelNotAllowed { .. }
        ));
        assert_eq!(
            ch.update_entitlement
                .refusal_problem()
                .ok_or("problem")?
                .code,
            "aifina.tax.channel_not_entitled"
        );
        assert!(!ch.can_install_new);

        // 3. Missing subscription is distinct from expired and channel mismatch.
        store.subscriptions.clear();
        let miss = preview_pack_impact(&mut store, &reader, &req).await?;
        assert_eq!(
            miss.update_entitlement,
            UpdateEntitlement::MissingSubscription
        );
        assert_eq!(
            miss.update_entitlement
                .refusal_problem()
                .ok_or("problem")?
                .code,
            "aifina.tax.subscription_missing"
        );

        // 4. Overlay scope mismatch, missing parent, incompatible parent, and unauthorized slot.
        store.subscriptions = vec![sub_row("2027-12-31T00:00:00Z", &["stable"])];
        let mut ov = base_req("ov-yy", "1.0.0", "YY", "stable")?;
        ov.pack_kind = "regional_overlay".into();
        ov.parent_base_pack_id = Some("base-xx".into());
        ov.parent_base_version_range = Some("^1.0.0".into());
        ov.populated_slots = BTreeSet::from(["slot_a".into()]);
        let scope_bad = preview_pack_impact(&mut store, &reader, &ov).await?;
        assert_eq!(
            scope_bad.applicability.problem_code(),
            Some(("aifina.tax.pack_scope_mismatch", 422))
        );

        ov.jurisdiction = "XX".into();
        ov.parent_base_pack_id = Some("absent-base".into());
        let no_parent = preview_pack_impact(&mut store, &reader, &ov).await?;
        assert_eq!(
            no_parent.applicability.problem_code(),
            Some(("aifina.tax.overlay_parent_missing", 422))
        );

        ov.parent_base_pack_id = Some("base-xx".into());
        ov.parent_base_version_range = Some("^2.0.0".into());
        let bad_ver = preview_pack_impact(&mut store, &reader, &ov).await?;
        assert_eq!(
            bad_ver.applicability.problem_code(),
            Some(("aifina.tax.overlay_parent_incompatible", 422))
        );

        ov.parent_base_version_range = Some("^1.0.0".into());
        ov.populated_slots = BTreeSet::from(["unauthorized_slot".into()]);
        let bad_slot = preview_pack_impact(&mut store, &reader, &ov).await?;
        assert_eq!(
            bad_slot.applicability.problem_code(),
            Some(("aifina.tax.overlay_slot_unauthorized", 422))
        );

        // 5. Already-installed identical digest is a noop (does not extend license or confirm filing).
        let mut same = base_req("base-xx", "1.0.0", "XX", "stable")?;
        same.content_sha256 = sha('a');
        let noop = preview_pack_impact(&mut store, &reader, &same).await?;
        assert_eq!(
            noop.applicability,
            ApplicabilityVerdict::AlreadyInstalledNoop
        );
        assert!(!noop.can_install_new);
        assert!(!noop.extends_license);
        assert!(!noop.confirms_filing);

        // 6. Role separation: installer/accountant without publish_prod cannot call tax.install_pack.
        let denied = authorize(&reader, command_ability("tax.install_pack"), false)
            .err()
            .ok_or("accountant must not publish prod pack")?;
        assert_eq!(denied.status, 403);
        assert_eq!(denied.code, "aifina.authz.access_denied");

        // 7. PackPinResolver keeps strict replay by default and requires explicit audit for override.
        let pin_r1_id = PrefixedUlid::parse("pin_01J00000000000000000000001")?;
        let pin_r2_id = PrefixedUlid::parse("pin_01J00000000000000000000002")?;
        let pins = vec![
            PackPinRecord {
                id: pin_r1_id.clone(),
                tenant_id: reader.tenant_id.clone(),
                org_id: reader.org_id.clone(),
                jurisdiction_code: "XX".into(),
                pack_family: "tax".into(),
                pack_id: "base-xx".into(),
                pack_semver: "1.0.0".into(),
                pinned_pack_sha256: sha('a'),
                calc_wasm_sha256: None,
                rule_trace_sha256: None,
                retroactive_amendment_of: None,
                replay_policy: ReplayPolicy::StrictHistoricalReplay,
                valid_from: d(2026, 12, 1)?,
                valid_to: Some(d(2027, 1, 1)?),
                recorded_at_ms: 100,
                superseded_by_id: Some(pin_r2_id.clone()),
                superseded_at_ms: Some(200),
            },
            PackPinRecord {
                id: pin_r2_id.clone(),
                tenant_id: reader.tenant_id.clone(),
                org_id: reader.org_id.clone(),
                jurisdiction_code: "XX".into(),
                pack_family: "tax".into(),
                pack_id: "base-xx".into(),
                pack_semver: "1.1.0".into(),
                pinned_pack_sha256: sha('b'),
                calc_wasm_sha256: None,
                rule_trace_sha256: None,
                retroactive_amendment_of: Some(pin_r1_id.clone()),
                replay_policy: ReplayPolicy::ApplyRetroactivePatch,
                valid_from: d(2026, 12, 29)?,
                valid_to: Some(d(2026, 12, 31)?),
                recorded_at_ms: 200,
                superseded_by_id: None,
                superseded_at_ms: None,
            },
        ];
        let strict = PackPinResolver::resolve(
            &pins,
            &PinResolutionRequest {
                tenant_id: reader.tenant_id.clone(),
                jurisdiction_code: "XX".into(),
                pack_family: Some("tax".into()),
                valid_date: d(2026, 12, 29)?,
                period_status: PeriodPinStatus::Closed,
                requested_policy: None,
                retroactive_audit: None,
            },
        )?;
        assert_eq!(strict.pin.id, pin_r1_id);
        assert_eq!(strict.available_retroactive_patch, Some(pin_r2_id.clone()));

        let missing_audit = PackPinResolver::resolve(
            &pins,
            &PinResolutionRequest {
                tenant_id: reader.tenant_id.clone(),
                jurisdiction_code: "XX".into(),
                pack_family: Some("tax".into()),
                valid_date: d(2026, 12, 29)?,
                period_status: PeriodPinStatus::Closed,
                requested_policy: Some(ReplayPolicy::ApplyRetroactivePatch),
                retroactive_audit: None,
            },
        );
        assert!(matches!(
            missing_audit,
            Err(PinResolutionError::RetroactiveAuditRequired(_))
        ));

        let explicit = PackPinResolver::resolve(
            &pins,
            &PinResolutionRequest {
                tenant_id: reader.tenant_id.clone(),
                jurisdiction_code: "XX".into(),
                pack_family: Some("tax".into()),
                valid_date: d(2026, 12, 29)?,
                period_status: PeriodPinStatus::Closed,
                requested_policy: Some(ReplayPolicy::ApplyRetroactivePatch),
                retroactive_audit: Some(RetroactivePatchAudit {
                    actor_id: reader.actor_id.clone(),
                    reason: "Apply amended rate for Dec 29-30".into(),
                    legal_basis: "Synthetic Z169 order".into(),
                    target_patch_pin_id: pin_r2_id.clone(),
                    approved_at_ms: 250,
                }),
            },
        )?;
        assert_eq!(explicit.pin.id, pin_r2_id);
        assert!(explicit.retroactive_audit_sha256.is_some());
        assert_eq!(store.execute_calls, 0);
        Ok(())
    })
}
