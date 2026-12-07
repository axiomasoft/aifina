//! RKN Order No. 179 artifact retrieval, digest, PDF/A-2u, Ed25519 signature, category scope,
//! retention (`>= 3 years`), and zero-subject-PII compliance verifier (`rkn179_verifier`).

use aifina_core::OrgId;
use aifina_ports::FileCustodyPort;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::pii_vault::retention::compute_act_retain_until;
use crate::pii_vault::rkn179_act_builder::{
    Rkn179BuiltEvidence, Rkn179Signer, SignedDetachedEnvelope, compute_signing_digest,
};
use crate::pii_vault::{DestructionSlot, PiiVaultError};

/// Validates ISO 19005 PDF/A conformance header & XMP `pdfaid` metadata produced by Typst 0.15.1.
pub(crate) fn validate_pdfa_bytes(pdf_bytes: &[u8], profile: &str) -> Result<(), PiiVaultError> {
    if !pdf_bytes.starts_with(b"%PDF-") || pdf_bytes.len() < 1024 {
        return Err(PiiVaultError::EvidenceVerification(
            "rendered artifact is not a valid PDF document".to_owned(),
        ));
    }
    if profile != "PDF/A-2u" && profile != "PDF/A-3u" {
        return Err(PiiVaultError::EvidenceVerification(format!(
            "unexpected PDF/A profile '{profile}'"
        )));
    }
    let haystack = String::from_utf8_lossy(pdf_bytes);
    if !haystack.contains("pdfaid:part") || !haystack.contains("pdfaid:conformance") {
        return Err(PiiVaultError::EvidenceVerification(
            "rendered PDF missing ISO 19005 PDF/A XMP pdfaid conformance metadata".to_owned(),
        ));
    }
    Ok(())
}

/// Retrieves the PDF/A act, detached electronic signature, and ISPDn journal extract through
/// [`FileCustodyPort`], verifies all digests, PDF/A metadata, Ed25519 signature, partial-vs-full
/// category scoping, >= 3-year retention, and zero forbidden subject PII leakage.
pub async fn verify_rkn179_evidence_artifacts(
    org_id: &OrgId,
    evidence: &Rkn179BuiltEvidence,
    destroyed_slot: DestructionSlot,
    destroyed_date_utc: &str,
    custody: &dyn FileCustodyPort,
    verifying_key: &VerifyingKey,
    forbidden_subject_pii_tokens: &[&str],
) -> Result<(), PiiVaultError> {
    let min_retain = compute_act_retain_until(destroyed_date_utc)?;
    if evidence.retain_act_until < min_retain {
        return Err(PiiVaultError::EvidenceVerification(format!(
            "retain_act_until '{}' < 3-year minimum '{min_retain}'",
            evidence.retain_act_until
        )));
    }

    if destroyed_slot == DestructionSlot::OptOperationalDek {
        for cat in &evidence.destroyed_categories {
            if cat.contains("CORE_STATUTORY_PII") {
                return Err(PiiVaultError::EvidenceVerification(
                    "partial OPT_OPERATIONAL_DEK act MUST NOT claim CORE_STATUTORY_PII destruction"
                        .to_owned(),
                ));
            }
        }
    }

    let pdf_bytes = custody
        .get_blob_stream(org_id, &evidence.pdfa_blob_ref, None, None)
        .await
        .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;
    let sig_bytes = custody
        .get_blob_stream(org_id, &evidence.signature_blob_ref, None, None)
        .await
        .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;
    let journal_bytes = custody
        .get_blob_stream(org_id, &evidence.journal_extract_blob_ref, None, None)
        .await
        .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;

    for blob_ref in [
        &evidence.pdfa_blob_ref,
        &evidence.signature_blob_ref,
        &evidence.journal_extract_blob_ref,
    ] {
        let verdict = custody
            .verify_custody_integrity(org_id, blob_ref)
            .await
            .map_err(|p| PiiVaultError::Problem(Box::new(p)))?;
        if !verdict.intact {
            return Err(PiiVaultError::EvidenceVerification(format!(
                "custody integrity check failed for '{}'",
                blob_ref.0
            )));
        }
    }

    let actual_pdf_sha = hex::encode(Sha256::digest(&pdf_bytes));
    let actual_sig_sha = hex::encode(Sha256::digest(&sig_bytes));
    let actual_journal_sha = hex::encode(Sha256::digest(&journal_bytes));
    if actual_pdf_sha != evidence.pdfa_sha256_hex
        || actual_sig_sha != evidence.signature_sha256_hex
        || actual_journal_sha != evidence.journal_extract_sha256_hex
    {
        return Err(PiiVaultError::EvidenceVerification(
            "custody artifact SHA-256 digest mismatch".to_owned(),
        ));
    }

    validate_pdfa_bytes(&pdf_bytes, &evidence.pdfa_profile)?;

    let env: SignedDetachedEnvelope = serde_json::from_slice(&sig_bytes).map_err(|e| {
        PiiVaultError::EvidenceVerification(format!("invalid signature envelope JSON: {e}"))
    })?;
    if env.pdfa_sha256_hex != actual_pdf_sha || env.journal_extract_sha256_hex != actual_journal_sha
    {
        return Err(PiiVaultError::EvidenceVerification(
            "signature envelope hashes do not match retrieved artifacts".to_owned(),
        ));
    }
    let expected_vk_hex = hex::encode(verifying_key.to_bytes());
    let expected_thumb = Rkn179Signer::certificate_thumbprint_for_key(verifying_key);
    if env.signer_actor_id.trim().is_empty()
        || env.signer_position.trim().is_empty()
        || env.verifying_key_hex != expected_vk_hex
        || !env
            .certificate_thumbprint
            .eq_ignore_ascii_case(&expected_thumb)
    {
        return Err(PiiVaultError::EvidenceVerification(
            "signature envelope signer identity or certificate thumbprint does not match trusted signer verifying key"
                .to_owned(),
        ));
    }
    let sig_raw = hex::decode(&env.signature_hex)
        .map_err(|e| PiiVaultError::EvidenceVerification(format!("bad signature hex: {e}")))?;
    let sig_arr: [u8; 64] = sig_raw.try_into().map_err(|_| {
        PiiVaultError::EvidenceVerification("signature length must be 64 bytes".to_owned())
    })?;
    let sig = Signature::from_bytes(&sig_arr);
    let digest = compute_signing_digest(
        &actual_pdf_sha,
        &actual_journal_sha,
        &env.operation_id,
        &env.signer_actor_id,
        &env.certificate_thumbprint,
    );
    verifying_key
        .verify(&digest, &sig)
        .map_err(|_| PiiVaultError::EvidenceVerification("Ed25519 signature invalid".to_owned()))?;

    let journal_text = String::from_utf8_lossy(&journal_bytes);
    let pdf_text = String::from_utf8_lossy(&pdf_bytes);
    for needle in forbidden_subject_pii_tokens {
        if needle.is_empty() {
            continue;
        }
        if journal_text.contains(needle) || pdf_text.contains(needle) {
            return Err(PiiVaultError::EvidenceVerification(
                "raw subject PII leaked into RKN-179 evidence artifact".to_owned(),
            ));
        }
    }

    Ok(())
}
