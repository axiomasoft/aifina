use super::*;

/// Extracted HR PII fields from `hr.order.hire` used to build a real `PreparedSubjectBundle`.
#[derive(Clone)]
pub struct HirePiiInput {
    /// Statutory archive JSON bytes (`CORE_PII` allowlist only).
    pub core_pii_json: Zeroizing<Vec<u8>>,
    /// Operational contact/payment JSON bytes (`OPERATIONAL_PII`).
    pub operational_pii_json: Zeroizing<Vec<u8>>,
    /// Blind-index fields (`SNILS_11`, optional `INN_FL_12`).
    pub blind_index_fields: Vec<(BlindIndexFieldKind, Zeroizing<String>)>,
    /// Hire date (used for initial 50/75y archival horizon).
    pub hired_on: BusinessDate,
    /// Subject category (`Employee` or `GphContractor`).
    pub subject_category: SubjectCategory,
}

/// Extracts dual-slot HR PII payloads from `hr.order.hire`.
pub fn extract_hire_pii(key: &str, p: &Value) -> Result<Option<HirePiiInput>> {
    if key != "hr.order.hire" {
        return Ok(None);
    }
    let (snils, name) = (
        p["snilsRaw"].as_str().unwrap_or(""),
        p["fullNamePii"].as_str().unwrap_or(""),
    );
    if snils.is_empty() || name.is_empty() {
        return Ok(None);
    }
    let inn = p.get("innRaw").and_then(Value::as_str);
    let mut core = serde_json::Map::from_iter([
        ("fullName".into(), json!(name)),
        ("snils".into(), json!(snils)),
    ]);
    if let Some(v) = inn {
        core.insert("inn".into(), json!(v));
    }
    for k in ["birthDate", "identityDoc", "passport"] {
        if let Some(v) = p.get(k).filter(|v| !v.is_null()) {
            core.insert(k.into(), v.clone());
        }
    }
    let mut op = serde_json::Map::new();
    for (s, d) in [
        ("operationalContactPii", "contact"),
        ("paymentDetails", "paymentDetails"),
    ] {
        if let Some(v) = p.get(s).filter(|v| !v.is_null()) {
            op.insert(d.into(), v.clone());
        }
    }
    let mut fields = vec![(BlindIndexFieldKind::Snils11, Zeroizing::new(snils.into()))];
    if let Some(v) = inn {
        fields.push((BlindIndexFieldKind::InnFl12, Zeroizing::new(v.into())));
    }
    let hired_on = p
        .get("hiredOn")
        .and_then(Value::as_str)
        .map(BusinessDate::parse)
        .transpose()
        .map_err(invalid)?
        .ok_or_else(|| invalid("hiredOn"))?;
    let subject_category = if p["employmentKind"] == "GPH_SERVICE" {
        SubjectCategory::GphContractor
    } else {
        SubjectCategory::Employee
    };
    Ok(Some(HirePiiInput {
        core_pii_json: Zeroizing::new(
            canonicalize_jcs_string(&Value::Object(core))
                .map_err(invalid)?
                .into_bytes(),
        ),
        operational_pii_json: Zeroizing::new(
            canonicalize_jcs_string(&Value::Object(op))
                .map_err(invalid)?
                .into_bytes(),
        ),
        blind_index_fields: fields,
        hired_on,
        subject_category,
    }))
}

/// Builds a dual-slot [`PreparedSubjectBundle`] wrapped under the external retention keyring
/// and returns `(bundle, op_ciphertext, arch_ciphertext)`.
pub fn prepare_hr_subject_bundle(
    keyring: Option<&dyn ExternalRetentionKeyringPort>,
    org_id: &OrgId,
    subject_id: &str,
    input: Option<&HirePiiInput>,
    now_ms: i64,
) -> Result<(PreparedSubjectBundle, Option<Vec<u8>>, Vec<u8>)> {
    let kr = keyring.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.pii_vault.external_custody_required",
            "External retention keyring custody required before storing HR PII",
        )
        .with_status(503)
    })?;
    let inp = input.ok_or_else(|| invalid("missing hire PII payload"))?;
    let root = kr
        .get_or_create_bucket_key(&format!("ORG_BIK_ROOT:{}", org_id.as_str()))
        .map_err(|e| {
            ProblemDetails::from_code("aifina.pii_vault.custody_error", e.to_string())
                .with_status(503)
        })?;
    let bik =
        PiiEnvelopeCrypto::derive_bik_org(org_id.as_str(), &root, 1, b"aifina-org-bik-salt-v1")
            .map_err(db_err)?;
    let (_, basis, until) = resolve_termination_retention(None, inp.hired_on)?;
    let bundle = PreparedSubjectBundle::encrypt(
        kr,
        CreateSubjectInput {
            org_id: org_id.clone(),
            subject_id: subject_id.to_owned(),
            party_id: None,
            subject_category: inp.subject_category,
            max_retention_basis: basis,
            effective_retain_until: Some(until),
            active_statutory_hold: false,
            litigation_hold: false,
            core_pii_json: inp.core_pii_json.clone(),
            operational_pii_json: inp.operational_pii_json.clone(),
            blind_index_fields: inp.blind_index_fields.clone(),
            kek_version: 1,
            active_index_keys: vec![(1, bik)],
            created_at_ms: now_ms,
            creation_date_utc: utc_date_from_epoch_secs(now_ms / 1000),
        },
    )
    .map_err(|e| {
        ProblemDetails::from_code("aifina.pii_vault.bundle_encrypt_failed", e.to_string())
            .with_status(500)
    })?;
    let slot = |s| {
        bundle
            .ciphers
            .iter()
            .find(|c| c.cipher_slot == s)
            .and_then(|c| c.ciphertext_blob.clone())
    };
    let op = slot(CipherSlot::OperationalPii);
    let arch = slot(CipherSlot::CorePii).ok_or_else(|| db_err("missing archive ciphertext"))?;
    Ok((bundle, op, arch))
}

/// Resolves archival lock state, `RetentionBasis`, and `effective_retain_until` for a case date.
pub fn resolve_termination_retention(
    pack_data_jcs: Option<&str>,
    case_date: BusinessDate,
) -> Result<(String, RetentionBasis, String)> {
    if let Some(raw) = pack_data_jcs
        && let Ok(pack) = serde_json::from_str::<PackData>(raw)
        && pack.catalog_attrs.contains_key("payroll_retention")
    {
        let pol = resolve_retention(&pack.catalog_attrs, case_date)?;
        let basis = if pol.retention_years >= 75 {
            RetentionBasis::Fz125Hr75y
        } else {
            RetentionBasis::Fz125Hr50y
        };
        return Ok((pol.archive_lock_state, basis, pol.retain_until.to_string()));
    }
    let (state, basis, years) = if case_date.inner().year() < 2003 {
        (
            "ARCHIVED_LOCKED_125FZ_75Y",
            RetentionBasis::Fz125Hr75y,
            75u16,
        )
    } else {
        (
            "ARCHIVED_LOCKED_125FZ_50Y",
            RetentionBasis::Fz125Hr50y,
            50u16,
        )
    };
    Ok((
        state.into(),
        basis,
        compute_release_retain_until(case_date.inner().year(), years).map_err(db_err)?,
    ))
}

/// Verifies that the 5-year HR payout tax hold has elapsed by `today_utc_iso`.
pub fn check_payout_tax_hold(
    payout_iso: &str,
    today_utc_iso: &str,
) -> std::result::Result<(), PiiVaultError> {
    let payout =
        BusinessDate::parse(payout_iso).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    let as_of =
        BusinessDate::parse(today_utc_iso).map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    let d = payout.inner();
    let hold_end = BusinessDate::new(
        d.year().saturating_add(5),
        d.month(),
        if d.month() == 2 && d.day() == 29 {
            28
        } else {
            d.day()
        },
    )
    .map_err(|e| PiiVaultError::Storage(e.to_string()))?;
    if as_of < hold_end {
        return Err(PiiVaultError::LegalHoldLocked(format!(
            "5-year HR payout tax hold active until {hold_end}"
        )));
    }
    Ok(())
}
