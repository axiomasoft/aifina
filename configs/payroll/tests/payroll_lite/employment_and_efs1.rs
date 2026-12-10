use super::mock_repo::{self, MemRepo, MockEgress, bd, test_ctx};
use aifina_config_payroll::application::egress_verify::{
    deliver_efs1_via_egress, issue_efs1_step_up_proof,
};
use aifina_config_payroll::application::hr::{
    HireEmploymentCommand, HrVaultKeys, SubmitSignedEfs1Command, hire_employment,
    submit_signed_efs1,
};
use aifina_config_payroll::domain::compute_efs1_deadline_ms;
use aifina_core::{OrgTimeZone, PrefixedUlid};
use futures_util::FutureExt;
use serde_json::{from_value, json};

fn msk() -> OrgTimeZone {
    OrgTimeZone::parse("Europe/Moscow").unwrap_or_else(|_| unreachable!())
}

#[test]
fn efs1_deadline_ends_at_local_midnight_in_each_russian_zone() -> Result<(), String> {
    // Friday 2026-03-06 hire: next working day is Monday 2026-03-09, 23:59:59 local time.
    let expected = [
        ("Europe/Kaliningrad", 1_773_093_599_000),
        ("Europe/Moscow", 1_773_089_999_000),
        ("Asia/Yekaterinburg", 1_773_082_799_000),
        ("Asia/Vladivostok", 1_773_064_799_000),
        ("Asia/Kamchatka", 1_773_057_599_000),
    ];
    for (zone, ms) in expected {
        let tz = OrgTimeZone::parse(zone).map_err(|e| e.to_string())?;
        let got =
            compute_efs1_deadline_ms("HIRE", bd("2026-03-06"), &[], &tz).map_err(|e| e.detail)?;
        assert_eq!(got, ms, "{zone}");
    }
    assert!(OrgTimeZone::parse("Mars/Olympus").is_err());
    Ok(())
}

#[test]
fn hire_uses_the_organisation_time_zone_and_defaults_to_moscow() -> Result<(), String> {
    let ctx = test_ctx();
    let keys = HrVaultKeys::derive_from_host_secret(&[0x5A; 32]);
    let dir = PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    let cmd = || -> HireEmploymentCommand {
        from_value(json!({
            "signedEventId": "o1", "snilsRaw": "112-233-445 95", "innRaw": "500100732259",
            "fullNamePii": "Ivanov Ivan", "directionId": dir, "employmentKind": "PRIMARY_TD",
            "fteFractionBps": 10_000, "hiredOn": "2026-03-06"
        }))
        .unwrap_or_else(|_| unreachable!())
    };
    let deadline = |tz: Option<&str>| -> Result<i64, String> {
        let mut repo = MemRepo {
            tz: tz
                .map(OrgTimeZone::parse)
                .transpose()
                .map_err(|e| e.to_string())?,
            ..MemRepo::default()
        };
        let receipt = hire_employment(&mut repo, &ctx, &keys, cmd(), 1_772_800_000_000)
            .now_or_never()
            .ok_or("pending")?
            .map_err(|e| e.detail)?;
        Ok(receipt.efs1_deadline_ts)
    };
    let default_zone = deadline(None)?;
    assert_eq!(default_zone, deadline(Some("Europe/Moscow"))?);
    assert_eq!(
        default_zone - deadline(Some("Asia/Vladivostok"))?,
        7 * 3_600_000
    );
    Ok(())
}

#[test]
fn hire_concurrent_dedup_efs1_bound_proof_and_confirmed_egress() -> Result<(), String> {
    let ctx = test_ctx();
    let keys = HrVaultKeys::derive_from_host_secret(&[0x5A; 32]);
    let dir = PrefixedUlid::generate("dir").map_err(|e| e.to_string())?;
    let mut repo = MemRepo {
        nw: vec![bd("2026-03-09")],
        ..MemRepo::default()
    };
    let mk = |ord: &str, snils: &str, kind: &str, fte: i64| -> HireEmploymentCommand {
        from_value(json!({
            "signedEventId": ord, "snilsRaw": snils, "innRaw": "500100732259",
            "fullNamePii": "Ivanov Ivan", "directionId": dir, "employmentKind": kind,
            "fteFractionBps": fte, "hiredOn": "2026-03-06"
        }))
        .unwrap_or_else(|_| unreachable!())
    };
    let r1 = hire_employment(
        &mut repo,
        &ctx,
        &keys,
        mk("o1", "112-233-445 95", "PRIMARY_TD", 10_000),
        1_772_800_000_000,
    )
    .now_or_never()
    .ok_or("y")?
    .map_err(|e| e.detail)?;
    let r2 = hire_employment(
        &mut repo,
        &ctx,
        &keys,
        mk("o2", "11223344595", "INTERNAL_CONCURRENT", 5_000),
        1_772_800_001_000,
    )
    .now_or_never()
    .ok_or("y")?
    .map_err(|e| e.detail)?;
    assert!(!r1.person_reused && r2.person_reused && r1.person_id == r2.person_id);
    assert_eq!(
        (repo.persons.len(), repo.emps.len(), repo.efs1.len()),
        (1, 2, 2)
    );
    assert_eq!(
        r1.efs1_deadline_ts,
        compute_efs1_deadline_ms("HIRE", bd("2026-03-06"), &repo.nw, &msk())
            .map_err(|e| e.detail)?
    );
    assert!(compute_efs1_deadline_ms("ДИСТ", bd("2026-03-06"), &[], &msk()).is_err());

    let ok_eg = MockEgress {
        count: Default::default(),
        status: 200,
        body: json!({"delivered": true, "deliveryReceiptId": "SFR-DEL-001"}),
    };
    let fail_eg = MockEgress {
        count: Default::default(),
        status: 200,
        body: json!({"delivered": false, "deliveryReceiptId": ""}),
    };
    let now_ms = 1_772_800_010_000;
    let valid_proof = issue_efs1_step_up_proof(
        &keys,
        &ctx,
        &r1.efs1_outbox_id,
        "c1",
        now_ms / 1000 - 5,
        300,
    )
    .map_err(|e| e.detail)?;

    let claims = mock_repo::Claims::new(r1.efs1_outbox_id.clone());
    let mut command = SubmitSignedEfs1Command {
        efs1_id: r1.efs1_outbox_id.clone(),
        xml_vaulter_ref: "c2-tampered".into(),
        human_actor_proof: Some(valid_proof),
    };
    let prepare =
        |egress: Option<&dyn aifina_ports::EgressPort>, command, claims: &mock_repo::Claims| {
            deliver_efs1_via_egress(egress, &keys, &ctx, command, now_ms, claims)
                .now_or_never()
                .ok_or("future unexpectedly pending")
        };
    assert!(prepare(Some(&ok_eg), command.clone(), &claims)?.is_err());
    command.xml_vaulter_ref = "c1".into();
    assert!(prepare(None, command.clone(), &claims)?.is_err());
    let mut extended = command.clone();
    let mut short_proof =
        issue_efs1_step_up_proof(&keys, &ctx, &r1.efs1_outbox_id, "c1", now_ms / 1000 - 5, 30)
            .map_err(|e| e.detail)?;
    short_proof.max_age_seconds = 300;
    extended.human_actor_proof = Some(short_proof);
    assert!(prepare(Some(&ok_eg), extended, &claims)?.is_err());
    assert_eq!(ok_eg.calls(), 0);

    let ghost = PrefixedUlid::generate("efs").map_err(|e| e.to_string())?;
    let ghost_proof = issue_efs1_step_up_proof(&keys, &ctx, &ghost, "c1", now_ms / 1000 - 5, 300)
        .map_err(|e| e.detail)?;
    let ghost_command = SubmitSignedEfs1Command {
        efs1_id: ghost,
        xml_vaulter_ref: "c1".into(),
        human_actor_proof: Some(ghost_proof),
    };
    assert_eq!(
        prepare(Some(&ok_eg), ghost_command, &claims)?
            .err()
            .ok_or("ghost accepted")?
            .status,
        409
    );
    assert_eq!(ok_eg.calls(), 0);

    // A provider error can arrive after it accepted a submission. Retrying cannot send it again.
    let other_claims = mock_repo::Claims::new(r1.efs1_outbox_id.clone());
    assert_eq!(
        prepare(Some(&fail_eg), command.clone(), &other_claims)?
            .err()
            .ok_or("failed acknowledgement accepted")?
            .status,
        502
    );
    assert_eq!(
        prepare(Some(&ok_eg), command.clone(), &other_claims)?
            .err()
            .ok_or("duplicate delivery")?
            .status,
        409
    );
    assert_eq!((ok_eg.calls(), fail_eg.calls()), (0, 1));

    let cancelled_claim = mock_repo::Claims::new(r1.efs1_outbox_id.clone());
    // Drop the future while the gateway is still waiting for a provider response.
    assert!(
        deliver_efs1_via_egress(
            Some(&mock_repo::UnansweredSubmission),
            &keys,
            &ctx,
            command.clone(),
            now_ms,
            &cancelled_claim
        )
        .now_or_never()
        .is_none()
    );
    let cancelled = prepare(Some(&ok_eg), command.clone(), &cancelled_claim)?
        .err()
        .ok_or("cancelled submission was sent twice")?;
    assert_eq!(cancelled.status, 409);
    assert_eq!(ok_eg.calls(), 0);

    let prep = prepare(Some(&ok_eg), command.clone(), &claims)?.map_err(|e| e.detail)?;
    let recovered = prepare(Some(&fail_eg), command, &claims)?.map_err(|e| e.detail)?;
    assert_eq!(recovered.delivery, prep.delivery);
    assert_eq!((ok_eg.calls(), fail_eg.calls()), (1, 1));
    submit_signed_efs1(&mut repo, &ctx, &keys, prep.clone(), now_ms)
        .now_or_never()
        .ok_or("y")?
        .map_err(|e| e.detail)?;
    assert_eq!(repo.efs1[0].status, "SIGNED_SENT");
    assert!(
        submit_signed_efs1(&mut repo, &ctx, &keys, prep, now_ms)
            .now_or_never()
            .ok_or("y")?
            .is_err()
    );
    Ok(())
}
