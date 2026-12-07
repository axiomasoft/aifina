//! RKN Order No. 179 (28.10.2022, §§2–8) PII Destruction Act & ISPDn Journal Extract builder,
//! Typst 0.15.1 `PDF/A-2u` renderer (`DocumentRenderPort`), electronic signature verifier, and
//! `FileCustodyPort` (`>= 3 years` WORM retention) evidence verifier.
//!
//! ## Explicit Specification Decision (RKN Order 179 §§3–7 vs. Zero-PII-in-PDF)
//!
//! Automated destruction under RKN Order 179 §2 requires TWO paired artifacts:
//! 1. The **Destruction Act** (`PDF/A-2u` + electronic signature), and
//! 2. The **ISPDn Journal Extract** (canonical RFC 8785 JCS JSON + `sys_audit_record`).
//!
//! - **Subject identity (RKN-179 §3 п. 4):** Strictly pseudonymous subject ULID (`pii_01J...`)
//!   and destroyed DEK SHA-256 fingerprint — **0 bytes** of subject FIO, SNILS, passport, INN,
//!   phone, or email appear in the WORM row, `sys_audit_record`, journal extract, or PDF/A.
//! - **Responsible persons / commission signers (RKN-179 §3 п. 11, §7):** Raw personal names are
//!   NEVER written to the WORM DB row (`pii_vault_destruction_act`), `sys_audit_record`, or ISPDn
//!   journal extract (which record only `actor_id` and `ukep_signature_id`). For the access-controlled
//!   signed PDF/A original, [`Rkn179SignerEvidenceMode`] makes the compliance policy explicit:
//!   - [`Rkn179SignerEvidenceMode::PseudonymousOfficialRoleId`] (default): renders position,
//!     official actor ID, and qualified certificate thumbprint (0 personal names in PDF).
//!   - [`Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames`][]: renders
//!     commission members' names, positions, and certificate thumbprints inside the access-controlled
//!     signed PDF/A original for full RKN-179 §3 п. 11 compliance sign-off, while keeping WORM DB
//!     and audit rows 100% free of personal names.

use aifina_core::{OrgId, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_ports::{
    CustodyBlobRef, CustodyHoldMode, DocumentRenderPort, FileCustodyPort, StatutoryFormTemplate,
    StatutoryPdfRenderRequest,
};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::pii_vault::retention::{compute_act_retain_until, parse_iso_date};
use crate::pii_vault::rkn179_verifier::{validate_pdfa_bytes, verify_rkn179_evidence_artifacts};
use crate::pii_vault::{
    CANONICAL_DESTRUCTION_METHOD, DestructionReasonCode, DestructionSlot, ISPDN_IDENTIFIER,
    PiiVaultError,
};

/// Explicit compliance policy governing how responsible signers appear in the signed PDF/A original.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Rkn179SignerEvidenceMode {
    /// Strict zero-names-in-PDF mode: renders position + actor ULID + certificate thumbprint.
    PseudonymousOfficialRoleId,
    /// Access-controlled signed PDF/A original carrying responsible commission names & positions
    /// per RKN Order 179 §§3–7 (WORM DB row and audit log still carry zero personal names).
    ControlledSignedOriginalWithCommissionNames,
}

/// Operator or external processor legal entity details (RKN Order 179 §3 пп. 1–2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rkn179EntityDetails {
    /// Full legal entity name (e.g. `ООО "Ромашка"`).
    pub legal_name: String,
    /// Legal entity INN (`10` or `12` digits).
    pub inn: String,
    /// Registered legal address.
    pub address: String,
}

/// Responsible official / destruction commission member signing the RKN-179 act.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rkn179Signer {
    /// Internal actor ULID (`usr_...`).
    pub actor_id: String,
    /// Official title / position (e.g. `Ответственный за организацию обработки ПДн`).
    pub position: String,
    /// Responsible person full name (required for `ControlledSignedOriginalWithCommissionNames`).
    pub controlled_pdf_display_name: Option<String>,
    /// Cryptographic certificate / public-key SHA-256 thumbprint (`64` lowercase hex chars).
    pub certificate_thumbprint: String,
}

impl Rkn179Signer {
    /// Computes the canonical 64-hex SHA-256 certificate thumbprint bound to `verifying_key`.
    #[must_use]
    pub fn certificate_thumbprint_for_key(verifying_key: &VerifyingKey) -> String {
        hex::encode(Sha256::digest(verifying_key.as_bytes()))
    }

    /// Constructs a cryptographically bound [`Rkn179Signer`] from a real signing key and name.
    #[must_use]
    pub fn from_verifying_key(
        actor_id: impl Into<String>,
        full_name: Option<String>,
        position: impl Into<String>,
        verifying_key: &VerifyingKey,
    ) -> Self {
        Self {
            actor_id: actor_id.into(),
            position: position.into(),
            controlled_pdf_display_name: full_name,
            certificate_thumbprint: Self::certificate_thumbprint_for_key(verifying_key),
        }
    }
}

/// Full input required to produce RKN Order 179 destruction evidence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rkn179ActInput {
    /// Tenant organization ID (`org_...`).
    pub org_id: OrgId,
    /// Durable operation ID (`cmd_...` / `pii_...`) guaranteeing idempotent custody keys.
    pub operation_id: String,
    /// Canonical act number (`ACT-RKN179-...`).
    pub act_number: String,
    /// Pseudonymous subject ULID (`pii_...`, NEVER raw subject PII).
    pub subject_id: String,
    /// Destroyed scope (`OPT_OPERATIONAL_DEK` vs `ALL_SUBJECT_KEYS`).
    pub destroyed_slot: DestructionSlot,
    /// Lowercase 64-hex SHA-256 of destroyed DEK(s).
    pub destroyed_key_sha256: String,
    /// Statutory destruction reason.
    pub reason_code: DestructionReasonCode,
    /// UTC destruction date (`YYYY-MM-DD`).
    pub destroyed_date_utc: String,
    /// UTC destruction timestamp ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
    pub destroyed_at_utc_iso: String,
    /// Paired WORM `sys_audit_record.id`.
    pub journal_audit_record_id: String,
    /// Operator legal entity details.
    pub operator: Rkn179EntityDetails,
    /// Optional processor details (when processing was delegated).
    pub processor: Option<Rkn179EntityDetails>,
    /// Non-empty list of responsible officials / commission signers.
    pub signers: Vec<Rkn179Signer>,
    /// Explicit PDF signer rendering mode.
    pub signer_mode: Rkn179SignerEvidenceMode,
}

/// Durable evidence bundle stored and locked in [`FileCustodyPort`] for `>= 3 years`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rkn179BuiltEvidence {
    /// Canonical act number.
    pub act_number: String,
    /// Durable operation ID.
    pub operation_id: String,
    /// Minimum retention date (`>= destroyed_date_utc + 3 years`).
    pub retain_act_until: String,
    /// Retain-until Unix epoch seconds applied to `FileCustodyPort`.
    pub retain_until_epoch_seconds: i64,
    /// Destroyed categories recorded in both PDF/A and journal extract.
    pub destroyed_categories: Vec<String>,
    /// Custody blob ref for the Typst 0.15.1 `PDF/A-2u` act.
    pub pdfa_blob_ref: CustodyBlobRef,
    /// SHA-256 hex of rendered `PDF/A-2u` bytes.
    pub pdfa_sha256_hex: String,
    /// PDF/A profile string (`"PDF/A-2u"`).
    pub pdfa_profile: String,
    /// Custody blob ref for the detached electronic signature envelope.
    pub signature_blob_ref: CustodyBlobRef,
    /// SHA-256 hex of the signature envelope bytes.
    pub signature_sha256_hex: String,
    /// Custody blob ref for the canonical JCS ISPDn journal extract.
    pub journal_extract_blob_ref: CustodyBlobRef,
    /// SHA-256 hex of the ISPDn journal extract bytes.
    pub journal_extract_sha256_hex: String,
    /// Canonical JCS bytes of the ISPDn journal extract.
    pub journal_extract_jcs: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SignedDetachedEnvelope {
    pub algorithm: String,
    pub act_number: String,
    pub operation_id: String,
    pub pdfa_sha256_hex: String,
    pub journal_extract_sha256_hex: String,
    pub signer_actor_id: String,
    pub signer_position: String,
    pub certificate_thumbprint: String,
    pub signature_hex: String,
    pub verifying_key_hex: String,
}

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

fn validate_input(input: &Rkn179ActInput, signing_key: &SigningKey) -> Result<(), PiiVaultError> {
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

fn iso_date_to_end_of_day_epoch_secs(iso: &str) -> Result<i64, PiiVaultError> {
    let d: Date = parse_iso_date(iso)?;
    let zdt = d
        .at(23, 59, 59, 0)
        .in_tz("UTC")
        .map_err(|e| PiiVaultError::EvidenceVerification(format!("UTC date conversion: {e}")))?;
    Ok(zdt.timestamp().as_second())
}

pub(crate) fn compute_signing_digest(
    pdf_sha256: &str,
    journal_sha256: &str,
    operation_id: &str,
    signer_actor_id: &str,
    certificate_thumbprint: &str,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"aifina.rkn179.evidence.v2\n");
    h.update(operation_id.as_bytes());
    h.update(b"\n");
    h.update(pdf_sha256.as_bytes());
    h.update(b"\n");
    h.update(journal_sha256.as_bytes());
    h.update(b"\n");
    h.update(signer_actor_id.as_bytes());
    h.update(b"\n");
    h.update(certificate_thumbprint.as_bytes());
    h.finalize().into()
}

/// Builds the RKN Order 179 PDF/A-2u act via [`DocumentRenderPort`] (`Typst 0.15.1`), signs
/// both act and ISPDn journal extract electronically with the responsible signer's key, stores &
/// locks all 3 artifacts in [`FileCustodyPort`] for `>= 3 years`, and verifies digests & signer
/// identity by reading them back.
pub async fn build_and_custody_rkn179_evidence(
    input: &Rkn179ActInput,
    renderer: &dyn DocumentRenderPort,
    custody: &dyn FileCustodyPort,
    signing_key: &SigningKey,
) -> Result<Rkn179BuiltEvidence, PiiVaultError> {
    validate_input(input, signing_key)?;
    let retain_act_until = compute_act_retain_until(&input.destroyed_date_utc)?;
    let retain_until_epoch_seconds = iso_date_to_end_of_day_epoch_secs(&retain_act_until)?;
    let categories = categories_for_destruction_slot(input.destroyed_slot);

    let signers_for_pdf: Vec<serde_json::Value> = input
        .signers
        .iter()
        .map(|s| {
            let rendered_identity = match input.signer_mode {
                Rkn179SignerEvidenceMode::PseudonymousOfficialRoleId => s.actor_id.clone(),
                Rkn179SignerEvidenceMode::ControlledSignedOriginalWithCommissionNames => s
                    .controlled_pdf_display_name
                    .clone()
                    .unwrap_or_else(|| s.actor_id.clone()),
            };
            serde_json::json!({
                "position": s.position,
                "renderedIdentity": rendered_identity,
                "signatureRef": s.certificate_thumbprint,
            })
        })
        .collect();

    let pdf_payload = serde_json::json!({
        "actNumber": input.act_number,
        "operationId": input.operation_id,
        "destroyedAtUtc": input.destroyed_at_utc_iso,
        "retainActUntil": retain_act_until,
        "operator": input.operator,
        "processor": input.processor,
        "ispdnIdentifier": ISPDN_IDENTIFIER,
        "subjectReference": input.subject_id,
        "destroyedSlot": input.destroyed_slot.as_sql(),
        "destroyedKeySha256": input.destroyed_key_sha256,
        "destructionMethod": CANONICAL_DESTRUCTION_METHOD,
        "destructionReasonCode": input.reason_code.as_sql(),
        "journalAuditRecordId": input.journal_audit_record_id,
        "destroyedCategories": categories,
        "signerEvidenceMode": input.signer_mode,
        "signers": signers_for_pdf,
    });
    let canonical_pdf_payload = canonicalize_jcs_string(&pdf_payload)
        .map_err(|e| PiiVaultError::EvidenceVerification(format!("JCS payload error: {e}")))?;

    let pdf_artifact = renderer
        .render_statutory_pdf(&StatutoryPdfRenderRequest {
            org_id: input.org_id.clone(),
            template: StatutoryFormTemplate::Rkn179DestructionAct,
            canonical_payload_jcs: canonical_pdf_payload,
            embedded_xml_bytes: None,
            pdf_a3u_hybrid: false,
        })
        .await
        .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;

    // Validate rendered Typst 0.15.1 PDF/A structure before custody.
    validate_pdfa_bytes(&pdf_artifact.pdf_bytes, &pdf_artifact.profile)?;

    // Build paired ISPDn journal extract (RKN Order 179 §2, §8 — strictly 0 personal names).
    let journal_extract_doc = serde_json::json!({
        "schemaVersion": "rkn179.ispdn_journal_extract.v1",
        "actNumber": input.act_number,
        "operationId": input.operation_id,
        "orgId": input.org_id.as_str(),
        "operator": input.operator,
        "processor": input.processor,
        "ispdnIdentifier": ISPDN_IDENTIFIER,
        "subjectReference": input.subject_id,
        "destroyedSlot": input.destroyed_slot.as_sql(),
        "destroyedCategories": categories,
        "destroyedKeySha256": input.destroyed_key_sha256,
        "destructionMethod": CANONICAL_DESTRUCTION_METHOD,
        "destructionReasonCode": input.reason_code.as_sql(),
        "destroyedAtUtc": input.destroyed_at_utc_iso,
        "journalAuditRecordId": input.journal_audit_record_id,
        "retainActUntil": retain_act_until,
        "signerActorIds": input.signers.iter().map(|s| &s.actor_id).collect::<Vec<_>>(),
    });
    let journal_extract_jcs = canonicalize_jcs_string(&journal_extract_doc)
        .map_err(|e| PiiVaultError::EvidenceVerification(format!("journal JCS error: {e}")))?;
    let journal_extract_sha256_hex = hex::encode(Sha256::digest(journal_extract_jcs.as_bytes()));

    let primary_signer = &input.signers[0];
    let digest = compute_signing_digest(
        &pdf_artifact.sha256_hex,
        &journal_extract_sha256_hex,
        &input.operation_id,
        &primary_signer.actor_id,
        &primary_signer.certificate_thumbprint,
    );
    let sig = signing_key.sign(&digest);
    let sig_env = SignedDetachedEnvelope {
        algorithm: "Ed25519-RKN179-Evidence".to_owned(),
        act_number: input.act_number.clone(),
        operation_id: input.operation_id.clone(),
        pdfa_sha256_hex: pdf_artifact.sha256_hex.clone(),
        journal_extract_sha256_hex: journal_extract_sha256_hex.clone(),
        signer_actor_id: primary_signer.actor_id.clone(),
        signer_position: primary_signer.position.clone(),
        certificate_thumbprint: primary_signer.certificate_thumbprint.clone(),
        signature_hex: hex::encode(sig.to_bytes()),
        verifying_key_hex: hex::encode(signing_key.verifying_key().to_bytes()),
    };
    let sig_bytes = canonicalize_jcs_bytes(&sig_env)
        .map_err(|e| PiiVaultError::EvidenceVerification(format!("sig JCS error: {e}")))?;

    // Store & WORM-lock all 3 artifacts in FileCustodyPort for >= 3 years.
    let pdf_put = custody
        .put_immutable_blob(
            &input.org_id,
            &pdf_artifact.pdf_bytes,
            "application/pdf",
            &format!("rkn179:{}:pdfa", input.operation_id),
        )
        .await
        .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;
    let sig_put = custody
        .put_immutable_blob(
            &input.org_id,
            &sig_bytes,
            "application/json",
            &format!("rkn179:{}:sig", input.operation_id),
        )
        .await
        .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;
    let journal_put = custody
        .put_immutable_blob(
            &input.org_id,
            journal_extract_jcs.as_bytes(),
            "application/json",
            &format!("rkn179:{}:journal", input.operation_id),
        )
        .await
        .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;

    for blob_ref in [&pdf_put.blob_ref, &sig_put.blob_ref, &journal_put.blob_ref] {
        let hold = custody
            .apply_retention_hold(
                &input.org_id,
                blob_ref,
                CustodyHoldMode::WormRetention,
                retain_until_epoch_seconds,
            )
            .await
            .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;
        if !hold.locked_http_423 || hold.retain_until_epoch_seconds < retain_until_epoch_seconds {
            return Err(PiiVaultError::EvidenceVerification(
                "FileCustodyPort failed to enforce >= 3-year WORM retention hold".to_owned(),
            ));
        }
    }

    let built = Rkn179BuiltEvidence {
        act_number: input.act_number.clone(),
        operation_id: input.operation_id.clone(),
        retain_act_until,
        retain_until_epoch_seconds,
        destroyed_categories: categories,
        pdfa_blob_ref: pdf_put.blob_ref,
        pdfa_sha256_hex: pdf_put.sha256_hex,
        pdfa_profile: pdf_artifact.profile,
        signature_blob_ref: sig_put.blob_ref,
        signature_sha256_hex: sig_put.sha256_hex,
        journal_extract_blob_ref: journal_put.blob_ref,
        journal_extract_sha256_hex: journal_put.sha256_hex,
        journal_extract_jcs,
    };

    verify_rkn179_evidence_artifacts(
        &input.org_id,
        &built,
        input.destroyed_slot,
        &input.destroyed_date_utc,
        custody,
        &signing_key.verifying_key(),
        &[],
    )
    .await?;

    Ok(built)
}
