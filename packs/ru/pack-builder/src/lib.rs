//! Offline `.atcp` v2 pack builder, release candidate generator, and baseline verification helpers.
//!
//! Extracted from `packs/ru/connector` as a dedicated dev/release crate so production
//! server/client crates never embed raw `packs/ru/atcp/` fixtures.

#![forbid(unsafe_code)]

/// Candidate generation for the external RU publisher.
pub mod release_candidate;

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes, scan_json_strict};
use aifina_tax::domain::pack::Archive;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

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

/// Verifies the publisher Ed25519 signature, canonical RFC 8785 JCS manifest, and archive inventory.
pub fn verify_release_archive(
    pubkey_hex: &str,
    manifest: &[u8],
    signature: &[u8],
    archive: &Archive,
) -> Result<String, Box<dyn std::error::Error>> {
    #[derive(Deserialize)]
    struct Entry {
        path: String,
        size_bytes: u64,
        sha256: String,
    }
    #[derive(Deserialize)]
    struct Release {
        files: Vec<Entry>,
        wasm_module_sha256: String,
    }
    let mut key = [0; 32];
    hex::decode_to_slice(pubkey_hex, &mut key)?;
    let sig = Signature::from_slice(signature)?;
    VerifyingKey::from_bytes(&key)?.verify_strict(manifest, &sig)?;
    scan_json_strict(manifest)?;
    let raw: serde_json::Value = serde_json::from_slice(manifest)?;
    if canonicalize_jcs_bytes(&raw)? != manifest {
        return Err("publisher manifest is not RFC 8785 canonical JSON".into());
    }
    let release: Release = serde_json::from_value(raw)?;
    let mut verified = BTreeSet::new();
    for file in &release.files {
        let bytes = archive.files.get(&file.path).ok_or("missing file")?;
        let bad = !verified.insert(&file.path)
            || u64::try_from(bytes.len())? != file.size_bytes
            || hex::encode(Sha256::digest(bytes)) != file.sha256;
        if bad {
            return Err(format!("invalid inventory entry '{}'", file.path).into());
        }
        if file.path.ends_with(".json") {
            scan_json_strict(bytes)?;
        }
    }
    if archive.files.len() != verified.len() {
        return Err("archive contains an undeclared file".into());
    }
    let mut digest = [0; 32];
    hex::decode_to_slice(&release.wasm_module_sha256, &mut digest)?;
    Ok(release.wasm_module_sha256)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_archive_parses_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let (manifest, data) = bundled_archive(None).parse()?;
        assert_eq!(manifest.jurisdiction, "RU");
        assert!(!data.rules.is_empty());
        Ok(())
    }

    #[test]
    fn release_verification_rejects_tampered_manifest_signature_and_inventory()
    -> Result<(), Box<dyn std::error::Error>> {
        let (raw, sig, arch) = (
            BUNDLED_MANIFEST_JCS.as_bytes(),
            BUNDLED_MANIFEST_SIG,
            bundled_archive(None),
        );
        let ok = |m, s, a| verify_release_archive(RU_PACK_PUBLISHER_PUBKEY_HEX, m, s, a);
        assert_eq!(ok(raw, sig, &arch)?.len(), 64);
        let (mut bm, mut bs) = (raw.to_vec(), sig.to_vec());
        (bm[0], bs[0]) = (bm[0] ^ 0x01, bs[0] ^ 0x80);
        let (mut bi, mut ex) = (bundled_archive(None), bundled_archive(None));
        bi.files.get_mut("rules/rules.json").ok_or("rules")?[0] ^= 0xFF;
        ex.files.insert("extra.json".into(), b"{}".to_vec());
        for (m, s, a) in [
            (bm.as_slice(), sig, &arch),
            (raw, bs.as_slice(), &arch),
            (raw, sig, &bi),
            (raw, sig, &ex),
        ] {
            assert!(ok(m, s, a).is_err());
        }
        Ok(())
    }
}
