use super::*;

/// Returns the exact destroyed categories for `slot`.
/// A partial `OPT_OPERATIONAL_DEK` act MUST identify ONLY operational data!
#[must_use]
pub fn categories_for_destruction_slot(slot: DestructionSlot) -> Vec<String> {
    match slot {
        DestructionSlot::OptOperationalDek => vec![
            "OPERATIONAL_PII (contact phone, normalized email, operational notes)".to_owned(),
            "OPERATIONAL_BLIND_INDEXES (PHONE_E164, EMAIL_NORM)".to_owned(),
        ],
        DestructionSlot::AllSubjectKeys => vec![
            "CORE_STATUTORY_PII (full name, passport, SNILS, FL INN statutory archive)".to_owned(),
            "OPERATIONAL_PII (contact phone, normalized email, operational notes)".to_owned(),
            "ALL_BLIND_INDEXES (INN_FL_12, SNILS_11, PHONE_E164, EMAIL_NORM, PASSPORT_HASH)"
                .to_owned(),
        ],
    }
}

fn validate_entity(label: &str, e: &Rkn179EntityDetails) -> Result<(), PiiVaultError> {
    if e.legal_name.trim().is_empty() || e.inn.trim().is_empty() || e.address.trim().is_empty() {
        return Err(PiiVaultError::EvidenceVerification(format!(
            "RKN-179 {label} details (legal_name, inn, address) must be non-empty"
        )));
    }
    Ok(())
}

fn is_valid_hex_thumbprint(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub(super) fn validate_input(
    input: &Rkn179ActInput,
    signing_key: &SigningKey,
) -> Result<(), PiiVaultError> {
    validate_entity("operator", &input.operator)?;
    if let Some(ref proc) = input.processor {
        validate_entity("processor", proc)?;
    }
    if input.subject_id.trim().is_empty()
        || input.act_number.trim().is_empty()
        || input.operation_id.trim().is_empty()
        || input.journal_audit_record_id.trim().is_empty()
        || input.destroyed_key_sha256.len() != 64
    {
        return Err(PiiVaultError::EvidenceVerification(
            "RKN-179 act missing required identifiers or 64-hex destroyed_key_sha256".to_owned(),
        ));
    }
    if input.signers.is_empty() {
        return Err(PiiVaultError::EvidenceVerification(
            "RKN-179 act requires at least one responsible signer".to_owned(),
        ));
    }
    let expected_primary_thumb =
        Rkn179Signer::certificate_thumbprint_for_key(&signing_key.verifying_key());
    for (idx, s) in input.signers.iter().enumerate() {
        if s.actor_id.trim().is_empty()
            || s.position.trim().is_empty()
            || s.certificate_thumbprint.trim().is_empty()
        {
            return Err(PiiVaultError::EvidenceVerification(
                "each RKN-179 signer requires actor_id, position, and certificate_thumbprint"
                    .to_owned(),
            ));
        }
        if !is_valid_hex_thumbprint(&s.certificate_thumbprint) {
            return Err(PiiVaultError::EvidenceVerification(format!(
                "RKN-179 signer '{}' certificate_thumbprint must be a real 64-hex cryptographic fingerprint (fabricated references rejected)",
                s.actor_id
            )));
        }
        if idx == 0
            && !s
                .certificate_thumbprint
                .eq_ignore_ascii_case(&expected_primary_thumb)
        {
            return Err(PiiVaultError::EvidenceVerification(format!(
                "primary RKN-179 signer '{}' certificate_thumbprint does not match the signing key",
                s.actor_id
            )));
        }
        if input.signer_mode
            == Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames
            && s.controlled_pdf_display_name
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .is_empty()
        {
            return Err(PiiVaultError::EvidenceVerification(
                "ControlledSignedOriginalWithCommissionNames requires controlled_pdf_display_name"
                    .to_owned(),
            ));
        }
    }
    let _ = parse_iso_date(&input.destroyed_date_utc)?;
    Ok(())
}

pub(super) fn iso_date_to_end_of_day_epoch_secs(iso: &str) -> Result<i64, PiiVaultError> {
    let d: Date = parse_iso_date(iso)?;
    let zdt = d
        .at(23, 59, 59, 0)
        .in_tz("UTC")
        .map_err(|e| PiiVaultError::EvidenceVerification(format!("UTC date conversion: {e}")))?;
    Ok(zdt.timestamp().as_second())
}
