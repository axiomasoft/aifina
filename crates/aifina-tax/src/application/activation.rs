//! Activation decisions made under the organization and pack lock.
use aifina_core::ProblemDetails;
use semver::{Version, VersionReq};
use std::collections::BTreeSet;
/// Signed base and overlay compatibility at the instant of activation.
pub fn check_overlay(
    parent: &Version,
    requirement: &VersionReq,
    slots: &BTreeSet<String>,
    populated: &BTreeSet<String>,
) -> Result<(), ProblemDetails> {
    if !requirement.matches(parent) {
        return Err(ProblemDetails::from_code(
            "aifina.tax.overlay_parent_incompatible",
            "parent pack version",
        )
        .with_status(422));
    }
    if !populated.is_subset(slots) {
        return Err(ProblemDetails::from_code(
            "aifina.tax.overlay_slot_unauthorized",
            "slot missing from signed base",
        )
        .with_status(422));
    }
    Ok(())
}
/// True for a new activation, false for the same installed bytes.
pub fn requires_install(
    current: Option<(&Version, &str)>,
    incoming: &Version,
    digest: &str,
    min_abi: &Version,
    core: &Version,
) -> Result<bool, ProblemDetails> {
    if min_abi > core {
        return Err(ProblemDetails::from_code(
            "aifina.tax.min_core_abi_unsupported",
            "core ABI below required version",
        )
        .with_status(422));
    }
    if let Some((version, previous)) = current {
        if incoming < version {
            return Err(ProblemDetails::from_code(
                "aifina.tax.tuf_rollback_detected",
                "pack version regressed",
            )
            .with_status(409));
        }
        if incoming == version {
            if previous != digest {
                return Err(ProblemDetails::from_code(
                    "aifina.tax.manifest_digest_conflict",
                    "version has different bytes",
                )
                .with_status(409));
            }
            return Ok(false);
        }
    }
    Ok(true)
}
