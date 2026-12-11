use std::collections::BTreeMap;

use aifina_core::{OrgId, PrefixedUlid};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};

use crate::{assistant_admission::*, assistant_window::*, *};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn balance(limit_minor: i64) -> CreditBudgetInvariant {
    CreditBudgetInvariant {
        limit_minor,
        reserved_minor: 0,
        spent_minor: 0,
    }
}

#[test]
fn metered_windows_reconcile_before_advancing() -> TestResult {
    let plan_id = PrefixedUlid::parse("pln_01J9Z8K4M2N6P8Q0R2S4T6V8W0")?;
    let account = PrefixedUlid::from_parts("ten", 1, 0, 2)?;
    let mut plan = AssistantPlan::new(plan_id, OrgId::from_parts(1, 0, 1), account, 5);
    let intent = || AssistantIntent {
        billing_month: "2026-03",
        request_fingerprint: "abcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcdabcd",
        ttl_secs: 30,
        binding: Tx1LeaseBinding {
            cmd_receipt_id: "cmd_01J9Z8K4M2N6P8Q0R2S4T6V8W0".into(),
            lease_token: "tx1".into(),
            deadline_epoch_secs: None,
        },
    };
    let tariff = AssistantTariff {
        cached_per_thousand: 1,
        uncached_per_thousand: 1,
        output_per_thousand: 1,
        voice_per_second: 1,
        ocr_per_twenty: 1,
    };
    let usage = AssistantUsage {
        cached_input: 1,
        uncached_input: 1,
        output: 1,
        voice_ms: 1001,
        ocr_pages: 21,
    };
    let caps = AssistantUsage {
        output: 9000,
        ..usage
    };
    assert_eq!(tariff.charge(usage)?, 7);
    assert_eq!(tariff.charge(AssistantUsage::default())?, 0);
    assert!(
        tariff
            .charge(AssistantUsage {
                voice_ms: -1,
                ..usage
            })
            .is_err()
    );
    let expensive = AssistantTariff {
        output_per_thousand: i64::MAX,
        ..tariff
    };
    assert!(expensive.charge(caps).is_err());
    assert!(plan.open(balance(14), expensive, caps, intent()).is_err());
    let exhausted = plan
        .open(balance(6), tariff, caps, intent())
        .err()
        .ok_or("expected exhaustion")?;
    assert_eq!(exhausted.status, 402);
    assert_eq!(exhausted.violations[0].code, "ai_credits_exhausted");
    assert!(exhausted.hint.is_some());
    for (step, rounds) in [(0, 2), (2, 2), (4, 1)] {
        let funds = balance(7 * i64::from(rounds));
        let window = plan
            .open(funds, tariff, caps, intent())?
            .ok_or("missing window")?;
        assert_eq!(window.rounds(), rounds);
        assert_eq!(window.limit().output, 1000);
        let request = window.request();
        assert_eq!(request.step, step.to_string());
        assert_eq!(request.max_estimated_minor, funds.limit_minor);
        let operation_key = compute_operation_key_uuidv5(&request.plan_id, &request.step);
        if step == 0 {
            assert_eq!(operation_key, "4851d389-606d-5f73-a219-653e219604ff");
        }
        let mut receipt = CreditLeaseToken {
            reservation_id: "reservation".into(),
            tenant_account_id: request.tenant_account_id.clone(),
            billing_month: request.billing_month.clone(),
            operation_key,
            lease_token: "credit lease".into(),
            reserved_minor: funds.limit_minor,
            actual_minor: None,
            state: CreditLeaseState::Reserved,
            lease_expires_at_secs: 30,
            cmd_receipt_id: Some(intent().binding.cmd_receipt_id),
            replayed: false,
        };
        assert!(window.settle(&receipt, &[caps]).is_err());
        assert_eq!(
            window
                .settle(&receipt, &[])?
                .ok_or("missing zero capture")?
                .actual_minor,
            0
        );
        let settle = window
            .settle(&receipt, &vec![usage; rounds as usize])?
            .ok_or("missing settlement")?;
        assert_eq!(settle.actual_minor, funds.limit_minor);
        assert!(plan.open(funds, tariff, caps, intent()).is_err());
        assert!(plan.reconcile(&receipt, rounds).is_err());
        receipt.state = CreditLeaseState::Settled;
        receipt.actual_minor = Some(settle.actual_minor);
        assert!(
            plan.outstanding()
                .ok_or("missing reservation")?
                .settle(&receipt, &[usage])?
                .is_none()
        );
        plan.reconcile(&receipt, rounds)?;
        receipt.replayed = true;
        plan.reconcile(&receipt, rounds)?;
    }
    assert!(plan.open(balance(14), tariff, caps, intent())?.is_none());
    Ok(())
}

#[test]
fn signed_provider_admission_and_paid_period_completion() -> TestResult {
    let issuer = SigningKey::from_bytes(&[11; 32]);
    let local_key = SigningKey::from_bytes(&[22; 32]);
    let key_id = "axioma-lic-ed25519-2026-q4";
    let mut ring = TrustedKeyRing::empty();
    ring.insert(key_id, issuer.verifying_key());
    let installed: BTreeMap<_, _> = CANONICAL_HW_TRAITS
        .into_iter()
        .map(|k| (k, k.as_str().to_owned()))
        .collect();
    let schema: Value = serde_json::from_str(AXLIC_SCHEMA_JSON)?;
    let mut payload = schema["examples"][1]["payload"].clone();
    let account = "ten_01J9Z8K4M2N6P8Q0R2S4T6V8W0";
    let instance = "inst_01J9Z8K4M2N6P8Q0R2S4T6V8W0";
    payload["accountId"] = json!(account);
    payload["issuedAt"] = json!("2026-03-01T00:00:00Z");
    let plane = &mut payload["planeAInstance"];
    plane["instanceId"] = json!(instance);
    plane["hwBinding"] = json!(build_hw_binding_from_traits(
        "00112233445566778899aabbccddeeff",
        &installed
    )?);
    let now = parse_iso_utc_epoch_secs("2026-03-20T00:00:00Z")?;
    plane["monotonicClockAnchorEpochSec"] = json!(now);
    plane["expiresAt"] = json!("2026-04-20T00:00:00Z");
    plane["paidThroughPeriod"] = json!("2026-03");
    let commercial = &mut payload["planeCTariffler"];
    commercial["activeSlots"] = json!([
        "app:accounting",
        "addon:ai_autopilot",
        "addon:local_ai_airgap"
    ]);
    commercial["airgapLocalAiEd25519Pub"] =
        json!(STANDARD.encode(local_key.verifying_key().as_bytes()));
    commercial["quotas"]["monthlyAiCreditsMinor"] = json!("14");
    let envelope = axlic_issuer::sign_payload_value_as_axlic(key_id, &issuer, &payload, &ring)?;
    let shares = split_secret_3_of_5_deterministic(&[7; 32], [8; 32]);
    let sign = |bundle: &[ShamirShare]| -> Result<_, aifina_core::ProblemDetails> {
        Ok(local_key.sign(&local_share_signing_bytes(
            account,
            instance,
            &envelope.payload_sha256_hex,
            bundle,
        )?))
    };
    let sig = sign(&shares)?;
    let mut three = installed.clone();
    three.remove(&CANONICAL_HW_TRAITS[0]);
    three.remove(&CANONICAL_HW_TRAITS[3]);
    let mut host = AssistantEvidence {
        account_id: account,
        instance_id: Some(instance),
        stored_seq: 5,
        stored_payload_sha256: Some(&envelope.payload_sha256_hex),
        quarantined: false,
        over_quota: false,
        paid_periods_closed: false,
        traits: &three,
        air_gapped: false,
        breaker_open: false,
        clock: ClockAnchorCheckInput {
            os_now_epoch_secs: now,
            stored_hwm_epoch_secs: now,
            signed_receipt_utc_secs: None,
            journal_max_posted_secs: None,
            lic_state_updated_secs: None,
            envelope_clock_anchor_secs: None,
            monotonic_timer_sample: None,
            persisted_tamper_detected: false,
        },
    };
    let run = |host: &AssistantEvidence<'_>, provider, command, period| {
        let op = AssistantOperation {
            class: classify_command_operation(command),
            period: Some(period),
            open_close_run: false,
            package_published_at_secs: None,
            active_tks_orgs: 0,
        };
        admit_assistant(&envelope.envelope_jcs, &ring, host, &op, provider)
    };
    let route = |host: &AssistantEvidence<'_>, provider| {
        run(host, provider, "doc.archive.export_93nk", "2026-03").map(|(_, r)| r)
    };
    let cloud = || AssistantProvider::Cloud(balance(14), 7);
    let local = || AssistantProvider::Local(&shares, &sig);
    assert!(matches!(route(&host, cloud())?, AssistantRoute::Cloud));
    assert!(matches!(route(&host, local())?, AssistantRoute::Local(key) if *key == [7;32]));
    #[cfg(target_os = "linux")]
    if let AssistantRoute::Local(secret) = route(&host, local())? {
        let dek = aifina_crypto_gost::mlock_rag_dek::RagDek::derive(&secret, &[2; 32])?;
        let sealed =
            include_bytes!("../../aifina-crypto-gost/tests/fixtures/licensed_shard.xchacha20");
        assert!(dek.with_shard(&[3; 24], &[2; 32], sealed, |bytes| bytes == [42; 4096])?);
    }
    let two = &shares[1..3];
    let two_sig = sign(two)?;
    assert_eq!(
        route(&host, AssistantProvider::Local(two, &two_sig))
            .err()
            .ok_or("two shares allowed")?
            .status,
        403
    );
    assert!(route(&host, AssistantProvider::Local(two, &sig)).is_err());
    let old_sig = local_key.sign(&local_share_signing_bytes(
        account,
        instance,
        "old payload",
        &shares,
    )?);
    assert!(route(&host, AssistantProvider::Local(&shares, &old_sig)).is_err());
    host.instance_id = None;
    assert!(route(&host, local()).is_err());
    host.instance_id = Some(instance);
    host.account_id = "wrong";
    assert!(route(&host, local()).is_err());
    host.account_id = account;
    host.breaker_open = true;
    assert!(matches!(
        route(&host, cloud())?,
        AssistantRoute::Deterministic(None)
    ));
    host.breaker_open = false;
    assert!(
        matches!(route(&host, AssistantProvider::Cloud(balance(6),7))?, AssistantRoute::Deterministic(Some(p)) if p.status == 402 && p.hint.is_some() && p.violations[0].code == "ai_credits_exhausted")
    );
    host.air_gapped = true;
    assert_eq!(
        route(&host, cloud()).err().ok_or("cloud allowed")?.status,
        403
    );
    host.clock.os_now_epoch_secs = now - 301;
    assert_eq!(
        route(&host, local())
            .err()
            .ok_or("rollback allowed")?
            .status,
        403
    );
    host.clock.os_now_epoch_secs = now;
    host.stored_payload_sha256 = Some("different");
    assert_eq!(
        route(&host, local())
            .err()
            .ok_or("conflict allowed")?
            .status,
        409
    );
    host.stored_payload_sha256 = Some(&envelope.payload_sha256_hex);
    host.clock.os_now_epoch_secs = parse_iso_utc_epoch_secs("2026-05-21T00:00:00Z")?;
    for command in [
        "ledger.month_close.run",
        "doc.primary.ukd_correction",
        "tax.compile_return",
        "doc.archive.export_93nk",
    ] {
        let (state, route) = run(&host, AssistantProvider::Deterministic, command, "2026-03")?;
        assert_eq!(state.plane_a_state, PlaneAState::LegacyStatutoryCompletion);
        assert!(matches!(route, AssistantRoute::Deterministic(None)));
    }
    assert_eq!(
        run(
            &host,
            AssistantProvider::Deterministic,
            "doc.primary.sale",
            "2026-04"
        )
        .err()
        .ok_or("new sale allowed")?
        .status,
        402
    );
    Ok(())
}
