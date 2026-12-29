use super::*;

pub(super) async fn verify(
    svc: &PiiVaultService<aifina_store_sqlite::pii_vault_sqlite::SqlitePiiVaultStore>,
    org_id: &OrgId,
    today_iso: &str,
    now_secs: i64,
) -> Result<(), String> {
    // Blocker 3 domain guard: operational contacts (`phone`, `mobilePhone`, `email`, unknown keys,
    // nested contacts) are rejected inside BOTH direct CORE_PII AND explicit `"core"` partition!
    for bad_core in [
        br#"{"fio":"Bad Core","phone":"+79991112233"}"#.as_slice(),
        br#"{"fio":"Bad Core","mobilePhone":"+79991112233"}"#.as_slice(),
        br#"{"fio":"Bad Core","workEmail":"a@b.ru"}"#.as_slice(),
        br#"{"fio":"Bad Core","identityDoc":{"mobilePhone":"+79991112233"}}"#.as_slice(),
        br#"{"fio":"Bad Core","customUnlistedKey":"secret"}"#.as_slice(),
        b"not-valid-json".as_slice(),
    ] {
        assert!(
            svc.create_subject(CreateSubjectInput {
                org_id: org_id.clone(),
                subject_id: "pii_01J00000000000000000000119".to_owned(),
                party_id: None,
                subject_category: SubjectCategory::Candidate,
                max_retention_basis: RetentionBasis::Candidate30d,
                effective_retain_until: Some(today_iso.to_owned()),
                active_statutory_hold: false,
                litigation_hold: false,
                core_pii_json: Zeroizing::new(bad_core.to_vec()),
                operational_pii_json: Zeroizing::new(b"{}".to_vec()),
                blind_index_fields: vec![],
                kek_version: 1,
                active_index_keys: vec![],
                created_at_ms: now_secs * 1000,
                creation_date_utc: today_iso.to_owned(),
            })
            .await
            .is_err(),
            "CORE_PII must enforce strict statutory allowlist for: {}",
            String::from_utf8_lossy(bad_core)
        );
    }
    assert!(
        aifina_org::pii_vault::partition_person_pii_payload_bytes(Some(
            br#"{"core":{"mobilePhone":"+79991112233"}}"#
        ))
        .is_err(),
        "Blocker 3: explicit core sub-object MUST reject non-allowlisted mobilePhone"
    );
    assert!(
        aifina_org::pii_vault::partition_person_pii_payload_bytes(Some(
            br#"{"core":{"fio":"Test","passport":{"contactPhone":"+79991112233"}}}"#
        ))
        .is_err(),
        "Blocker 3: explicit core sub-object MUST reject nested operational contact fields"
    );
    let (part_core, part_opt, part_bi) =
        aifina_org::pii_vault::partition_person_pii_payload_bytes(Some(
            r#"{"core":{"fio":"Иванов Иван"},"mobilePhone":"+79991112233","workEmail":"ivan@example.ru"}"#.as_bytes(),
        ))
        .map_err(|e| e.to_string())?;
    assert!(
        String::from_utf8_lossy(&part_core).contains("Иванов Иван")
            && !String::from_utf8_lossy(&part_core).contains("+79991112233")
            && !String::from_utf8_lossy(&part_core).contains("ivan@example.ru"),
        "Blocker 3: top-level mobilePhone/workEmail must never enter CORE_PII"
    );
    assert!(
        String::from_utf8_lossy(&part_opt).contains("+79991112233")
            && String::from_utf8_lossy(&part_opt).contains("ivan@example.ru")
    );
    assert!(
        part_bi
            .iter()
            .any(|(k, _)| *k == BlindIndexFieldKind::PhoneE164)
            && part_bi
                .iter()
                .any(|(k, _)| *k == BlindIndexFieldKind::EmailNorm)
    );

    Ok(())
}
