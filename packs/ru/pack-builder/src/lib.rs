//! Offline `.atcp` v2 pack builder, release candidate generator, and baseline verification helpers.
//!
//! Extracted from `packs/ru/connector` as a dedicated dev/release crate so production
//! server/client crates never embed raw `packs/ru/atcp/` fixtures.

#![forbid(unsafe_code)]

/// Candidate generation for the external RU publisher.
pub mod release_candidate;

use aifina_core::ProblemDetails;
use aifina_tax::domain::pack::Archive;

/// Trusted Ed25519 publisher verifying key hex for `packs/ru/atcp/manifest.jcs.sig`.
pub const RU_PACK_PUBLISHER_PUBKEY_HEX: &str =
    "18825e02aee00fdbb524ccfd0663048b0a4ff1b9b227a42ed7446dac80d9829e";
/// Embedded signed `.atcp` rules JSON (`packs/ru/atcp/rules/rules.json`).
pub const BUNDLED_VAT_RULES_JSON: &str = include_str!("../../atcp/rules/rules.json");
/// Embedded signed `.atcp` KVO & KKT 1199 catalog JSON (`packs/ru/atcp/catalogs/vat_kvo_and_kkt1199.json`).
pub const BUNDLED_VAT_CATALOGS_JSON: &str =
    include_str!("../../atcp/catalogs/vat_kvo_and_kkt1199.json");
/// Embedded signed `.atcp` CoA profile JSON (`packs/ru/atcp/coa_profile.json`).
pub const BUNDLED_COA_PROFILE_JSON: &str = include_str!("../../atcp/coa_profile.json");
/// Embedded canonical RFC 8785 JCS manifest (`packs/ru/atcp/manifest.jcs.json`).
pub const BUNDLED_MANIFEST_JCS: &str = include_str!("../../atcp/manifest.jcs.json");
/// Embedded Ed25519 manifest signature (`packs/ru/atcp/manifest.jcs.sig`).
pub const BUNDLED_MANIFEST_SIG: &[u8] = include_bytes!("../../atcp/manifest.jcs.sig");

pub(crate) fn bad_pack(detail: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.tax.invalid_pack_data", detail.to_string()).with_status(422)
}

/// Builds an [`Archive`] from the bundled signed `packs/ru/atcp/` files for [`Archive::parse`].
#[must_use]
pub fn bundled_archive(module: Option<Vec<u8>>) -> Archive {
    let files = [
        (
            "catalogs/catalog_attributes.json",
            include_str!("../../atcp/catalogs/catalog_attributes.json"),
        ),
        (
            "catalogs/coverage_registry.json",
            include_str!("../../atcp/catalogs/coverage_registry.json"),
        ),
        (
            "catalogs/vat_kvo_and_kkt1199.json",
            BUNDLED_VAT_CATALOGS_JSON,
        ),
        ("coa_profile.json", BUNDLED_COA_PROFILE_JSON),
        (
            "golden_tests/vat_2026.json",
            include_str!("../../atcp/golden_tests/vat_2026.json"),
        ),
        (
            "onboarding_presets.json",
            include_str!("../../atcp/onboarding_presets.json"),
        ),
        (
            "report_mappings.json",
            include_str!("../../atcp/report_mappings.json"),
        ),
        ("rules/rules.json", BUNDLED_VAT_RULES_JSON),
        (
            "schemas/knd1151001_5_12.xsd",
            include_str!("../../atcp/schemas/knd1151001_5_12.xsd"),
        ),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.as_bytes().to_vec()))
    .collect();
    Archive {
        bytes: Vec::new(),
        manifest: BUNDLED_MANIFEST_JCS.as_bytes().to_vec(),
        signature: BUNDLED_MANIFEST_SIG.to_vec(),
        files,
        module,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, VerifyingKey};
    use sha2::{Digest, Sha256};

    #[test]
    fn bundled_archive_parses_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let archive = bundled_archive(None);
        let (manifest, data) = archive.parse()?;
        assert_eq!(manifest.jurisdiction, "RU");
        assert!(!data.rules.is_empty());
        Ok(())
    }

    #[test]
    fn release_verification_rejects_tampered_manifest_signature_and_inventory()
    -> Result<(), Box<dyn std::error::Error>> {
        let mut kb = [0u8; 32];
        hex::decode_to_slice(RU_PACK_PUBLISHER_PUBKEY_HEX, &mut kb)?;
        let (vk, sig) = (
            VerifyingKey::from_bytes(&kb)?,
            Signature::from_slice(BUNDLED_MANIFEST_SIG)?,
        );
        let raw = BUNDLED_MANIFEST_JCS.as_bytes();
        vk.verify_strict(raw, &sig)?;
        let mut bad_m = raw.to_vec();
        bad_m[0] ^= 0x01;
        assert!(vk.verify_strict(&bad_m, &sig).is_err());
        let mut bad_s = BUNDLED_MANIFEST_SIG.to_vec();
        bad_s[0] ^= 0x80;
        assert!(
            vk.verify_strict(raw, &Signature::from_slice(&bad_s)?)
                .is_err()
        );
        let mj: serde_json::Value = serde_json::from_str(BUNDLED_MANIFEST_JCS)?;
        let f = &mj["files"].as_array().ok_or("files")?[0];
        let (path, sha) = (
            f["path"].as_str().ok_or("path")?,
            f["sha256"].as_str().ok_or("sha")?,
        );
        let mut arch = bundled_archive(None);
        let e = arch.files.get_mut(path).ok_or("entry")?;
        assert_eq!(hex::encode(Sha256::digest(&*e)), sha);
        e[0] ^= 0xFF;
        assert_ne!(hex::encode(Sha256::digest(&*e)), sha);
        Ok(())
    }
}
