//! Shared mutation precondition and sealed manifest hashing.

use aifina_core::{BusinessDate, ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};

/// Operations affecting the retained document, including revision pointer changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CustodyMutation {
    /// Delete the archived object.
    DeleteBlob,
    /// Replace the current version.
    CommitNewVersion,
    /// Reinstate an older revision.
    RestoreRevision,
}

/// Check an existing archive row before any destructive custody operation.
pub fn guard_mutation(
    operation: CustodyMutation,
    retain_until: Option<BusinessDate>,
    today: BusinessDate,
) -> Result<(), ProblemDetails> {
    if retain_until.is_none_or(|end| today <= end) {
        return Err(aifina_core::problem_from_code(
            "aifina.archive.legal_hold_locked",
            format!("{operation:?} blocked by archive retention"),
        )
        .with_status(423));
    }
    Ok(())
}

/// Hash the canonical bytes of a manifest object after strict I-JSON validation.
pub fn manifest_blake3(json: &[u8]) -> Result<[u8; 32], ProblemDetails> {
    scan_json_strict(json).map_err(crate::invalid)?;
    let manifest: serde_json::Map<String, serde_json::Value> =
        serde_json::from_slice(json).map_err(crate::invalid)?;
    let canonical = canonicalize_jcs_bytes(&manifest).map_err(crate::invalid)?;
    Ok(*blake3::hash(&canonical).as_bytes())
}

/// Obtain a new archive timestamp from the SKZI provider. Only a detached
/// CAdES-E-A that verifies over the same original can become new evidence.
pub fn restamp_archive(
    provider: &dyn aifina_ports::crypto::ArchiveRestampPort,
    original: &[u8],
    previous: &aifina_ports::CmsSignature,
) -> Result<aifina_ports::CmsSignature, ProblemDetails> {
    use aifina_ports::CadesLevel::CadesEA;
    if original.is_empty() || previous.der_bytes.is_empty() || !previous.detached {
        return Err(crate::invalid(
            "restamping requires original bytes and detached CMS",
        ));
    }
    if !provider.verify_detached(original, previous)?.valid {
        return Err(crate::invalid(
            "prior signature does not verify over the original",
        ));
    }
    let before = provider.inspect_cms_metadata(previous)?;
    let next = provider.restamp_cades_ea(original, previous)?;
    if next.level != CadesEA || !next.detached || next.der_bytes.is_empty() {
        return Err(crate::invalid("provider did not return detached CAdES-E-A"));
    }
    let verified = provider.verify_detached(original, &next)?;
    let after = provider.inspect_cms_metadata(&next)?;
    if !verified.valid
        || verified.cades_level != CadesEA
        || after.detected_level() != CadesEA
        || before.signature_value_digest.is_empty()
        || before.signature_value_digest != after.signature_value_digest
        || after.archive_timestamp_v3_count <= before.archive_timestamp_v3_count
    {
        return Err(crate::invalid(
            "restamp did not preserve the signature and add archival evidence",
        ));
    }
    Ok(next)
}
